//! Tangentmappning: en tangentkombination skickar en text i stället för
//! tangentens vanliga kod. Kombinationer skrivs som `F5`, `Ctrl+Alt+K`, `Shift+F12`, `Home`.
//! Tangentfiler (`.key`) från SecureCRT kan importeras (rader som skickar en sträng).

use egui::{Key, Modifiers};

/// Tolkar en kombination som "Ctrl+Shift+F5".
pub fn parse_combo(s: &str) -> Option<(Modifiers, Key)> {
    let mut mods = Modifiers::NONE;
    let mut key = None;
    for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" => mods.alt = true,
            _ => key = Some(Key::ALL.iter().copied().find(|k| k.name().eq_ignore_ascii_case(part))?),
        }
    }
    Some((mods, key?))
}

/// Mappar SecureCRT:s VK-namn till Remotish tangentnamn.
fn vk_name(vk: &str) -> Option<String> {
    let v = vk.strip_prefix("VK_")?;
    Some(match v {
        "PRIOR" => "PageUp".into(),
        "NEXT" => "PageDown".into(),
        "HOME" => "Home".into(),
        "END" => "End".into(),
        "INSERT" => "Insert".into(),
        "DELETE" => "Delete".into(),
        "UP" => "ArrowUp".into(),
        "DOWN" => "ArrowDown".into(),
        "LEFT" => "ArrowLeft".into(),
        "RIGHT" => "ArrowRight".into(),
        "TAB" => "Tab".into(),
        "RETURN" => "Enter".into(),
        "ESCAPE" => "Escape".into(),
        "BACK" => "Backspace".into(),
        f if f.starts_with('F') && f[1..].parse::<u8>().is_ok() => f.to_string(),
        c if c.len() == 1 && c.chars().all(|c| c.is_ascii_alphanumeric()) => c.to_string(),
        _ => return None,
    })
}

/// Importerar en SecureCRT-tangentfil. Returnerar (mappningar, antal rader som inte kunde tas med,
/// t.ex. VT-funktioner som `VT_KEYPAD_5`).
pub fn import_securecrt(text: &str) -> (Vec<(String, String)>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for line in text.lines().map(|l| l.trim_end_matches('\r')) {
        let fields: Vec<&str> = line.split(['\t', ' ']).filter(|f| !f.is_empty()).collect();
        if fields.len() < 3 || fields[0].starts_with("Version") {
            continue;
        }
        let action = line.find('"').and_then(|start| line.rfind('"').filter(|end| *end > start).map(|end| &line[start + 1..end]));
        let (Some(name), Some(action)) = (vk_name(fields[1]), action) else {
            skipped += 1;
            continue;
        };
        let mut combo = String::new();
        for (flag, label) in [('C', "Ctrl+"), ('A', "Alt+"), ('S', "Shift+")] {
            if fields[0].contains(flag) {
                combo.push_str(label);
            }
        }
        combo.push_str(&name);
        out.push((combo, action.to_string()));
    }
    (out, skipped)
}

pub fn to_text(map: &[(String, String)]) -> String {
    map.iter().map(|(k, v)| format!("{k} => {v}")).collect::<Vec<_>>().join("\n")
}

pub fn from_text(text: &str) -> Vec<(String, String)> {
    text.lines().filter_map(|l| l.split_once("=>")).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).filter(|(k, _)| !k.is_empty()).collect()
}

/// Fångar mappade tangenter i `ui` innan terminalen ser dem. Returnerar bytes att skicka.
pub fn intercept(ui: &mut egui::Ui, map: &[(String, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (combo, text) in map {
        if let Some((mods, key)) = parse_combo(combo)
            && ui.input_mut(|i| i.consume_key(mods, key))
        {
            out.extend(crate::buttons::expand(text));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos() {
        assert_eq!(parse_combo("F5"), Some((Modifiers::NONE, Key::F5)));
        let (m, k) = parse_combo("Ctrl+Alt+K").unwrap();
        assert!(m.ctrl && m.alt && !m.shift && k == Key::K);
        assert_eq!(parse_combo("shift + pageup").map(|(_, k)| k), Some(Key::PageUp));
        assert!(parse_combo("Ctrl+").is_none());
        assert!(parse_combo("Hyper+X").is_none());
    }

    #[test]
    fn imports_securecrt_keymap_file() {
        let text = "Version = 1\r\nN\tVK_CLEAR            \tVT_KEYPAD_5\r\nN       VK_F1   \"\\e[M\"\r\nSC\tVK_F5\t\"show run\\r\"\r\n";
        let (map, skipped) = import_securecrt(text);
        assert_eq!(map, vec![("F1".to_string(), "\\e[M".to_string()), ("Ctrl+Shift+F5".to_string(), "show run\\r".to_string())]);
        assert_eq!(skipped, 1);
        assert_eq!(crate::buttons::expand(&map[0].1), b"\x1b[M");
        assert_eq!(from_text(&to_text(&map)), map);
    }

    #[test]
    fn imports_bundled_securecrt_files_if_present() {
        let dir = std::path::Path::new(r"C:\Program Files\VanDyke Software\SecureCRT\Keymaps");
        let Ok(text) = std::fs::read_to_string(dir.join("vt100.key")) else { return };
        let (map, _) = import_securecrt(&text);
        assert!(map.iter().any(|(k, v)| k == "Delete" && v == "\\177"), "{map:?}");
        assert_eq!(crate::buttons::expand("\\177"), vec![0x7f]);
        for (combo, _) in &map {
            assert!(parse_combo(combo).is_some(), "kan inte tolka {combo}");
        }
    }
}
