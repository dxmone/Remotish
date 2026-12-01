//! Håller öppna sessioner och skickar kommandon till flera samtidigt,
//! som kommandofönstret (skicka kommandon till alla sessioner).

use crate::{SessionCommand, SessionEvent, SessionHandle};
use std::collections::BTreeMap;

pub type SessionId = u64;

pub struct ManagedSession {
    pub name: String,
    pub handle: SessionHandle,
    pub connected: bool,
    pub closed: Option<Option<String>>,
}

#[derive(Default)]
pub struct SessionManager {
    sessions: BTreeMap<SessionId, ManagedSession>,
    next_id: SessionId,
}

/// Mål för multi-send.
#[derive(Debug, Clone, PartialEq)]
pub enum SendTarget {
    One(SessionId),
    All,
    Some(Vec<SessionId>),
}

impl SessionManager {
    pub fn add(&mut self, name: impl Into<String>, handle: SessionHandle) -> SessionId {
        self.next_id += 1;
        self.sessions.insert(self.next_id, ManagedSession { name: name.into(), handle, connected: false, closed: None });
        self.next_id
    }

    pub fn get(&self, id: SessionId) -> Option<&ManagedSession> {
        self.sessions.get(&id)
    }

    pub fn ids(&self) -> Vec<SessionId> {
        self.sessions.keys().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Skickar till målet. Bara anslutna, ej stängda sessioner tar emot. Returnerar antal mottagare.
    pub fn send(&self, target: &SendTarget, bytes: &[u8]) -> usize {
        let wanted = |id: &SessionId| match target {
            SendTarget::One(one) => one == id,
            SendTarget::All => true,
            SendTarget::Some(list) => list.contains(id),
        };
        self.sessions
            .iter()
            .filter(|(id, s)| wanted(id) && s.connected && s.closed.is_none())
            .filter(|(_, s)| s.handle.commands.send(SessionCommand::Input(bytes.to_vec())).is_ok())
            .count()
    }

    /// Skickar ett protokollkommando (`SessionCommand::Special`) till en ansluten session.
    pub fn send_special(&self, id: SessionId, cmd: crate::SpecialCommand) -> bool {
        self.sessions
            .get(&id)
            .filter(|s| s.connected && s.closed.is_none())
            .is_some_and(|s| s.handle.commands.send(SessionCommand::Special(cmd)).is_ok())
    }

    /// Hämtar alla väntande händelser per session och uppdaterar status.
    pub fn poll(&mut self) -> Vec<(SessionId, SessionEvent)> {
        let mut out = Vec::new();
        for (id, s) in &mut self.sessions {
            while let Ok(ev) = s.handle.events.try_recv() {
                match &ev {
                    SessionEvent::Connected => s.connected = true,
                    SessionEvent::Closed(err) => {
                        s.connected = false;
                        s.closed = Some(err.clone());
                    }
                    _ => {}
                }
                out.push((*id, ev));
            }
        }
        out
    }

    pub fn close(&mut self, id: SessionId) {
        if let Some(s) = self.sessions.remove(&id) {
            s.handle.close();
        }
    }

    pub fn close_all(&mut self) {
        for (_, s) in std::mem::take(&mut self.sessions) {
            s.handle.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel_pair;

    #[test]
    fn broadcast_reaches_only_connected_sessions() {
        let mut m = SessionManager::default();
        let (h1, io1) = channel_pair();
        let (h2, io2) = channel_pair();
        let (h3, mut io3) = channel_pair();
        let a = m.add("a", h1);
        let b = m.add("b", h2);
        let c = m.add("c", h3);
        io1.events.send(SessionEvent::Connected).unwrap();
        io2.events.send(SessionEvent::Connected).unwrap();
        io2.events.send(SessionEvent::Closed(None)).unwrap();
        io3.events.send(SessionEvent::Connected).unwrap();
        assert_eq!(m.poll().len(), 4);

        assert_eq!(m.send(&SendTarget::All, b"uptime\r"), 2, "b är stängd");
        assert_eq!(m.send(&SendTarget::One(a), b"x"), 1);
        assert_eq!(m.send(&SendTarget::Some(vec![b, c]), b"y"), 1);

        let mut io1 = io1;
        let got1: Vec<_> = std::iter::from_fn(|| io1.commands.try_recv().ok()).collect();
        let got3: Vec<_> = std::iter::from_fn(|| io3.commands.try_recv().ok()).collect();
        assert_eq!(got1, vec![SessionCommand::Input(b"uptime\r".to_vec()), SessionCommand::Input(b"x".to_vec())]);
        assert_eq!(got3, vec![SessionCommand::Input(b"uptime\r".to_vec()), SessionCommand::Input(b"y".to_vec())]);
        drop(io2);

        m.close(a);
        assert_eq!(io1.commands.try_recv().unwrap(), SessionCommand::Close);
        assert_eq!(m.len(), 2);
    }
}
