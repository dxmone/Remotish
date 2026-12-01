//! Rlogin (RFC 1282): användarnamn och terminaltyp skickas i ett handslag, sedan går data rått i
//! båda riktningarna. Servern styr klienten med brådskande (out-of-band) kontrollbytes; 0x80 ber
//! om fönsterstorleken, som klienten då skickar som ett 12 bytes meddelande (`FF FF s s`, rader,
//! kolumner, bredd och höjd i bildpunkter) och sedan på nytt vid varje storleksändring. tokio kan
//! inte läsa brådskande data, så den hämtas med `recv(MSG_OOB)` (socket2) när data kommer och med
//! jämna mellanrum.

use crate::{ConnectParams, SessionCommand, SessionEvent, SessionIo};
use std::mem::MaybeUninit;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Kontrollbyten: servern vill ha fönsterstorleken.
pub const WINDOW_REQUEST: u8 = 0x80;
/// Kontrollbyten: kasta utdata som inte skrivits ut ännu.
pub const FLUSH_OUTPUT: u8 = 0x02;

/// Handslaget: `\0lokal-användare\0fjärranvändare\0terminal/hastighet\0`.
pub fn handshake(local_user: &str, remote_user: &str, terminal: &str) -> Vec<u8> {
    let mut v = vec![0u8];
    for part in [local_user, remote_user, &format!("{terminal}/38400")] {
        v.extend_from_slice(part.as_bytes());
        v.push(0);
    }
    v
}

/// Fönsterstorleken (RFC 1282 "window change control sequence"): `FF FF 's' 's'`, sedan rader,
/// kolumner, bredd och höjd i bildpunkter som 16-bitars tal i nätverksordning.
pub fn window_change(cols: u16, rows: u16) -> [u8; 12] {
    let mut m = [0xFF, 0xFF, b's', b's', 0, 0, 0, 0, 0, 0, 0, 0];
    m[4..6].copy_from_slice(&rows.to_be_bytes());
    m[6..8].copy_from_slice(&cols.to_be_bytes());
    m
}

/// Läser en brådskande byte om en väntar (icke-blockerande).
fn read_urgent(stream: &tokio::net::TcpStream) -> Option<u8> {
    let sock = socket2::SockRef::from(stream);
    let mut b = [MaybeUninit::<u8>::uninit(); 1];
    match sock.recv_out_of_band(&mut b) {
        // SAFETY: recv har skrivit `n` = 1 byte i bufferten.
        Ok(1) => Some(unsafe { b[0].assume_init() }),
        _ => None,
    }
}

pub(crate) async fn run(params: ConnectParams, mut io: SessionIo) -> Result<(), String> {
    let s = &params.settings;
    let hooks = params.hooks.clone();
    let port = s.effective_port().unwrap_or(513);
    io.status(format!("Ansluter till {}:{port}…", s.host));
    hooks.trace(&io.events, format!("Ansluter till {}:{port}", s.host));
    let stream = crate::proxy::connect(&s.host, port, s.proxy.as_ref(), crate::proxy::proxy_password(s.proxy.as_ref()).as_deref()).await?;
    stream.set_nodelay(true).ok();
    hooks.stats.update(|i| {
        i.protocol = "RLogin".into();
        i.remote_address = format!("{}:{port}", s.host);
    });
    let (mut reader, mut writer) = stream.into_split();
    let local = std::env::var("USERNAME").unwrap_or_else(|_| "remotish".into());
    let remote = s.username.clone().filter(|u| !u.is_empty()).unwrap_or_else(|| local.clone());
    let hello = handshake(&local, &remote, &s.terminal.emulation);
    hooks.trace(&io.events, format!("Handslag: lokal {local}, fjärr {remote}, terminal {}/38400", s.terminal.emulation));
    writer.write_all(&hello).await.map_err(|e| e.to_string())?;
    hooks.stats.bytes_sent.fetch_add(hello.len() as u64, Ordering::Relaxed);
    // Servern bekräftar med en nollbyte.
    let mut first = [0u8; 1];
    tokio::time::timeout(Duration::from_secs(20), reader.read_exact(&mut first))
        .await
        .map_err(|_| "Rlogin-servern svarade inte".to_string())?
        .map_err(|e| format!("Rlogin: {e}"))?;
    if first[0] != 0 {
        io.data(&first);
    }
    hooks.stats.update(|i| i.connected_at = Some(std::time::SystemTime::now()));
    let _ = io.events.send(SessionEvent::Connected);
    let mut size = (params.cols, params.rows);
    // Servern har bett om fönsterstorleken: skicka den vid varje ändring.
    let mut send_size = false;
    let mut buf = vec![0u8; 16 * 1024];
    let mut poll = tokio::time::interval(Duration::from_millis(200));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // Brådskande kontrollbytes (RFC 1282).
        while let Some(control) = read_urgent(reader.as_ref()) {
            hooks.trace(&io.events, format!("Kontrollbyte 0x{control:02X} från servern"));
            if control & WINDOW_REQUEST != 0 {
                send_size = true;
                let msg = window_change(size.0, size.1);
                hooks.trace(&io.events, format!("Skickar fönsterstorlek {}x{}", size.0, size.1));
                writer.write_all(&msg).await.map_err(|e| e.to_string())?;
                hooks.stats.bytes_sent.fetch_add(msg.len() as u64, Ordering::Relaxed);
            }
        }
        tokio::select! {
            n = reader.read(&mut buf) => {
                let n = n.map_err(|e| e.to_string())?;
                if n == 0 {
                    return Ok(());
                }
                hooks.stats.bytes_received.fetch_add(n as u64, Ordering::Relaxed);
                io.data(&buf[..n]);
            }
            _ = poll.tick() => {}
            cmd = io.commands.recv() => match cmd {
                Some(SessionCommand::Input(bytes)) => {
                    writer.write_all(&bytes).await.map_err(|e| e.to_string())?;
                    hooks.stats.bytes_sent.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                }
                Some(SessionCommand::Resize { cols, rows }) => {
                    size = (cols, rows);
                    if send_size {
                        hooks.trace(&io.events, format!("Skickar fönsterstorlek {cols}x{rows}"));
                        writer.write_all(&window_change(cols, rows)).await.map_err(|e| e.to_string())?;
                        hooks.stats.bytes_sent.fetch_add(12, Ordering::Relaxed);
                    }
                }
                Some(SessionCommand::Special(_)) => {}
                Some(SessionCommand::Close) | None => return Ok(()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_bytes() {
        assert_eq!(handshake("a", "root", "xterm"), b"\0a\0root\0xterm/38400\0");
    }

    #[test]
    fn window_change_bytes() {
        assert_eq!(window_change(132, 43), [0xFF, 0xFF, b's', b's', 0, 43, 0, 132, 0, 0, 0, 0]);
    }
}
