//! Flik för grafiska sessioner (VNC och inbäddad RDP) i flikläge.

use egui::{Event, EventFilter, Key, Sense, TextureOptions};
use remotish_session::SessionEvent;
use remotish_session::graphic::{GraphicHandle, NamedKey, RemoteInput};
use uuid::Uuid;

pub struct RemoteTab {
    pub handle: GraphicHandle,
    pub title: String,
    pub status: String,
    pub closed: bool,
    pub connected: bool,
    pub connection: Option<Uuid>,
    texture: Option<egui::TextureHandle>,
    generation: u64,
    modifiers: egui::Modifiers,
    recorder: Option<remotish_session::recording::AviRecorder>,
    last_capture: Option<std::time::Instant>,
    /// Senast färdiga inspelning.
    pub last_recording: Option<std::path::PathBuf>,
}

pub fn named_key(key: Key) -> Option<NamedKey> {
    Some(match key {
        Key::Enter => NamedKey::Enter,
        Key::Backspace => NamedKey::Backspace,
        Key::Tab => NamedKey::Tab,
        Key::Escape => NamedKey::Escape,
        Key::ArrowUp => NamedKey::Up,
        Key::ArrowDown => NamedKey::Down,
        Key::ArrowLeft => NamedKey::Left,
        Key::ArrowRight => NamedKey::Right,
        Key::Home => NamedKey::Home,
        Key::End => NamedKey::End,
        Key::PageUp => NamedKey::PageUp,
        Key::PageDown => NamedKey::PageDown,
        Key::Insert => NamedKey::Insert,
        Key::Delete => NamedKey::Delete,
        Key::F1 => NamedKey::F(1),
        Key::F2 => NamedKey::F(2),
        Key::F3 => NamedKey::F(3),
        Key::F4 => NamedKey::F(4),
        Key::F5 => NamedKey::F(5),
        Key::F6 => NamedKey::F(6),
        Key::F7 => NamedKey::F(7),
        Key::F8 => NamedKey::F(8),
        Key::F9 => NamedKey::F(9),
        Key::F10 => NamedKey::F(10),
        Key::F11 => NamedKey::F(11),
        Key::F12 => NamedKey::F(12),
        _ => return None,
    })
}

/// Tecknet för en bokstavs-/siffertangent (används när Ctrl/Alt hålls ned och egui inte ger text).
fn key_char(key: Key) -> Option<char> {
    let name = key.name();
    let mut chars = name.chars();
    let c = chars.next()?;
    (chars.next().is_none() && c.is_ascii_alphanumeric()).then(|| c.to_ascii_lowercase())
}

impl RemoteTab {
    pub fn new(handle: GraphicHandle, title: String, connection: Option<Uuid>) -> Self {
        Self {
            handle,
            title,
            status: "Ansluter…".into(),
            closed: false,
            connected: false,
            connection,
            texture: None,
            generation: u64::MAX,
            modifiers: egui::Modifiers::NONE,
            recorder: None,
            last_capture: None,
            last_recording: None,
        }
    }

    pub fn recording(&self) -> bool {
        self.recorder.is_some()
    }

    /// Startar inspelning (Motion-JPEG-AVI, 5 bilder/s) till `dir`.
    pub fn start_recording(&mut self, dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
        let (w, h) = self.handle.framebuffer.lock().map(|f| (f.width, f.height)).unwrap_or((0, 0));
        if w == 0 {
            return Err("Sessionen har ingen bild ännu".into());
        }
        let path = remotish_session::recording::recording_path(dir, &self.title);
        let rec = remotish_session::recording::AviRecorder::create(&path, w, h, 5).map_err(|e| e.to_string())?;
        self.recorder = Some(rec);
        self.last_capture = None;
        Ok(path)
    }

    /// Stoppar inspelningen och skriver färdigt filen.
    pub fn stop_recording(&mut self) -> Option<Result<std::path::PathBuf, String>> {
        let rec = self.recorder.take()?;
        let res = rec.finish().map_err(|e| e.to_string());
        if let Ok(p) = &res {
            self.last_recording = Some(p.clone());
        }
        Some(res)
    }

    /// Fångar en ruta om det är dags (5 bilder/s).
    pub fn capture(&mut self) {
        let Some(rec) = &mut self.recorder else { return };
        if self.last_capture.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(200)) {
            return;
        }
        self.last_capture = Some(std::time::Instant::now());
        if let Ok(f) = self.handle.framebuffer.lock() {
            let _ = rec.add_frame(&f);
        }
    }

    pub fn has_texture(&self) -> bool {
        self.texture.is_some()
    }

    /// Hämtar händelser. Returnerar true om något ändrats.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(ev) = self.handle.events.try_recv() {
            any = true;
            match ev {
                SessionEvent::Status(s) => self.status = s,
                SessionEvent::Connected => {
                    self.connected = true;
                    self.status = "Ansluten".into();
                }
                SessionEvent::Closed(err) => {
                    self.closed = true;
                    self.connected = false;
                    self.status = match err {
                        Some(e) => format!("Frånkopplad: {e}"),
                        None => "Frånkopplad".into(),
                    };
                }
                SessionEvent::Data(_) | SessionEvent::RemoteClipboard(_) | SessionEvent::ResizeUnsupported(..) | SessionEvent::LoggedOff => {}
            }
        }
        let generation = self.handle.framebuffer.lock().map(|f| f.generation).unwrap_or(0);
        any || generation != self.generation
    }

    fn send_modifiers(&mut self, m: egui::Modifiers) {
        for (now, before, key) in [(m.shift, self.modifiers.shift, NamedKey::Shift), (m.ctrl, self.modifiers.ctrl, NamedKey::Ctrl), (m.alt, self.modifiers.alt, NamedKey::Alt)] {
            if now != before {
                self.handle.send(RemoteInput::Key { key, down: now });
            }
        }
        self.modifiers = m;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        // Ladda om texturen när bilden ändrats.
        if let Ok(f) = self.handle.framebuffer.lock()
            && f.generation != self.generation
            && f.width > 0
        {
            let image = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.rgba);
            match &mut self.texture {
                Some(t) => t.set(image, TextureOptions::LINEAR),
                None => self.texture = Some(ui.ctx().load_texture(format!("remote-{}", self.title), image, TextureOptions::LINEAR)),
            }
            self.generation = f.generation;
        }

        let mut toggle = false;
        ui.horizontal(|ui| {
            ui.small(&self.status);
            let label = if self.recorder.is_some() { "⏹ Stoppa inspelning" } else { "⏺ Spela in" };
            toggle = self.connected && ui.small_button(label).clicked();
            if self.recorder.is_some() {
                ui.colored_label(egui::Color32::from_rgb(220, 60, 60), "● REC");
            }
        });
        if toggle {
            if self.recorder.is_some() {
                if let Some(Ok(p)) = self.stop_recording() {
                    self.status = format!("Inspelning sparad: {}", p.display());
                }
            } else {
                let dir = crate::zmodem_view::default_download_dir().join("Remotish-inspelningar");
                self.status = match self.start_recording(&dir) {
                    Ok(p) => format!("Spelar in till {}", p.display()),
                    Err(e) => e,
                };
            }
        }
        let avail = ui.available_size();
        let (response, painter) = ui.allocate_painter(avail, Sense::click_and_drag());
        painter.rect_filled(response.rect, 0.0, egui::Color32::from_gray(20));
        let Some(texture) = &self.texture else {
            painter.text(response.rect.center(), egui::Align2::CENTER_CENTER, &self.status, egui::FontId::proportional(16.0), egui::Color32::GRAY);
            return;
        };
        let size = texture.size_vec2();
        let scale = (response.rect.width() / size.x).min(response.rect.height() / size.y).clamp(0.05, 1.0);
        let image_rect = egui::Rect::from_center_size(response.rect.center(), size * scale);
        painter.image(texture.id(), image_rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);

        if self.closed || !self.connected {
            return;
        }
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        let focused = response.has_focus();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(response.id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true })
            });
        }
        let to_remote = |p: egui::Pos2| -> (u16, u16) {
            let x = ((p.x - image_rect.min.x) / scale).clamp(0.0, size.x - 1.0);
            let y = ((p.y - image_rect.min.y) / scale).clamp(0.0, size.y - 1.0);
            (x as u16, y as u16)
        };

        let events = ui.input(|i| i.events.clone());
        let hovered = response.hovered();
        for ev in events {
            match ev {
                Event::PointerMoved(p) if hovered && image_rect.contains(p) => {
                    let (x, y) = to_remote(p);
                    self.handle.send(RemoteInput::MouseMove { x, y });
                }
                Event::PointerButton { pos, button, pressed, .. } if hovered && image_rect.contains(pos) => {
                    let (x, y) = to_remote(pos);
                    self.handle.send(RemoteInput::MouseMove { x, y });
                    let b = match button {
                        egui::PointerButton::Primary => 0,
                        egui::PointerButton::Secondary => 1,
                        egui::PointerButton::Middle => 2,
                        _ => continue,
                    };
                    self.handle.send(RemoteInput::MouseButton { button: b, down: pressed });
                }
                Event::MouseWheel { delta, .. } if hovered => {
                    let steps = delta.y.signum() as i16 * (delta.y.abs().ceil() as i16).clamp(1, 5);
                    if steps != 0 {
                        self.handle.send(RemoteInput::Wheel { delta: steps });
                    }
                }
                Event::Text(text) if focused => {
                    for c in text.chars() {
                        self.handle.send(RemoteInput::Text(c));
                    }
                }
                Event::Paste(text) if focused => {
                    for c in text.chars() {
                        self.handle.send(RemoteInput::Text(if c == '\n' { '\r' } else { c }));
                    }
                }
                Event::Key { key, pressed, modifiers, .. } if focused => {
                    self.send_modifiers(modifiers);
                    if let Some(k) = named_key(key) {
                        self.handle.send(RemoteInput::Key { key: k, down: pressed });
                    } else if pressed
                        && (modifiers.ctrl || modifiers.alt)
                        && !(modifiers.ctrl && modifiers.alt)
                        && let Some(c) = key_char(key)
                    {
                        // Ctrl/Alt + bokstav ger ingen text i egui; skicka tecknet med modifieraren nedtryckt.
                        self.handle.send(RemoteInput::Text(c));
                    }
                }
                _ => {}
            }
        }
        if !focused && self.modifiers != egui::Modifiers::NONE {
            self.send_modifiers(egui::Modifiers::NONE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_mapping() {
        assert_eq!(named_key(Key::F5), Some(NamedKey::F(5)));
        assert_eq!(named_key(Key::A), None);
        assert_eq!(key_char(Key::A), Some('a'));
        assert_eq!(key_char(Key::Num7), Some('7'));
        assert_eq!(key_char(Key::Enter), None);
    }
}
