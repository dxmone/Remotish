//! Knappfält och kommandohanterare: namngivna
//! knappar som skickar en text till aktiv session eller alla sessioner. Sparas per användare i
//! `%APPDATA%\Remotish\buttons.json`.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandButton {
    pub label: String,
    /// Text med escape-sekvenser: `\r` `\n` `\t` `\e` (ESC) `\\`.
    pub text: String,
    pub to_all: bool,
}

/// Tolkar escape-sekvenser i knapptext.
pub fn expand(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut b = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            continue;
        }
        match chars.next() {
            Some('r') => out.push(b'\r'),
            Some('n') => out.push(b'\n'),
            Some('t') => out.push(b'\t'),
            Some('e') => out.push(0x1b),
            Some('\\') => out.push(b'\\'),
            Some(d @ '0'..='7') => {
                // Oktal \ooo (t.ex. \177 = DEL), upp till tre siffror.
                let mut v = d.to_digit(8).unwrap_or(0);
                for _ in 0..2 {
                    match chars.clone().next().and_then(|c| c.to_digit(8)) {
                        Some(x) => {
                            v = v * 8 + x;
                            chars.next();
                        }
                        None => break,
                    }
                }
                out.push(v as u8);
            }
            Some(other) => {
                out.push(b'\\');
                let mut b = [0u8; 4];
                out.extend_from_slice(other.encode_utf8(&mut b).as_bytes());
            }
            None => out.push(b'\\'),
        }
    }
    out
}

pub fn load(path: &Path) -> Vec<CommandButton> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(path: &Path, buttons: &[CommandButton]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(buttons).map_err(std::io::Error::other)?)
}

/// Redigerare för knapparna. Returnerar true när listan ändrats.
pub fn editor(ui: &mut egui::Ui, buttons: &mut Vec<CommandButton>) -> bool {
    let mut changed = false;
    let mut remove = None;
    egui::Grid::new("buttons-edit").num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
        ui.strong("Etikett");
        ui.strong("Skicka (\\r = Enter)");
        ui.strong("Till alla");
        ui.label("");
        ui.end_row();
        for (i, b) in buttons.iter_mut().enumerate() {
            changed |= ui.add(egui::TextEdit::singleline(&mut b.label).desired_width(120.0)).changed();
            changed |= ui.add(egui::TextEdit::singleline(&mut b.text).desired_width(260.0)).changed();
            changed |= ui.checkbox(&mut b.to_all, "").changed();
            if ui.small_button("🗑").clicked() {
                remove = Some(i);
            }
            ui.end_row();
        }
    });
    if let Some(i) = remove {
        buttons.remove(i);
        changed = true;
    }
    if ui.button("➕ Ny knapp").clicked() {
        buttons.push(CommandButton { label: "Ny".into(), text: "\\r".into(), to_all: false });
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes() {
        assert_eq!(expand("show ver\\r"), b"show ver\r");
        assert_eq!(expand("a\\tb\\nc\\e[0m\\\\"), b"a\tb\nc\x1b[0m\\");
        assert_eq!(expand("C:\\x"), b"C:\\x", "okänd escape lämnas orörd");
        assert_eq!(expand("åäö"), "åäö".as_bytes());
        assert_eq!(expand("\\177\\000\\33[0m"), b"\x7f\x00\x1b[0m");
    }

    #[test]
    fn persistence() {
        let p = std::env::temp_dir().join(format!("remotish-buttons-{}.json", std::process::id()));
        let b = vec![CommandButton { label: "Ver".into(), text: "show version\\r".into(), to_all: true }];
        save(&p, &b).unwrap();
        assert_eq!(load(&p), b);
        std::fs::remove_file(&p).unwrap();
        assert!(load(&p).is_empty());
    }
}
