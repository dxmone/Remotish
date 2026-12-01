//! Säker upplösning av TFTP-filnamn mot serverns rotkatalog.

use std::path::{Component, Path, PathBuf};

/// Varför ett filnamn avvisades.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("tomt filnamn")]
    Empty,
    #[error("filnamnet försöker lämna rotkatalogen")]
    Traversal,
    #[error("ogiltigt tecken i filnamnet")]
    InvalidCharacter,
}

/// Översätter ett begärt filnamn till en sökväg under `root`.
///
/// Inledande `/` eller `\` tolkas relativt roten (många enheter begär
/// `/fil.bin`). `..`, enhetsbokstäver (`C:`), UNC-prefix och NUL avvisas.
/// Symlänkar kontrolleras separat av servern via `canonicalize`.
pub fn resolve_path(root: &Path, requested: &str) -> Result<PathBuf, PathError> {
    if requested.contains('\0') {
        return Err(PathError::InvalidCharacter);
    }
    // Behandla båda separatorerna lika oavsett plattform.
    let normalized = requested.replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err(PathError::Empty);
    }
    let mut out = root.to_path_buf();
    let mut depth = 0usize;
    for part in trimmed.split('/') {
        match part {
            "" | "." => continue,
            ".." => return Err(PathError::Traversal),
            _ => {}
        }
        if part.contains(':') {
            // Enhetsbokstav eller NTFS-alternativ dataström.
            return Err(PathError::Traversal);
        }
        // Dubbelkolla med plattformens egen tolkning av komponenten.
        let mut comps = Path::new(part).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => return Err(PathError::Traversal),
        }
        out.push(part);
        depth += 1;
    }
    if depth == 0 {
        return Err(PathError::Empty);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_names() {
        let root = Path::new("/srv/tftp");
        assert_eq!(resolve_path(root, "a.bin"), Ok(root.join("a.bin")));
        assert_eq!(resolve_path(root, "/a.bin"), Ok(root.join("a.bin")));
        assert_eq!(
            resolve_path(root, "dir/./b.cfg"),
            Ok(root.join("dir").join("b.cfg"))
        );
    }

    #[test]
    fn rejects_traversal() {
        let root = Path::new("/srv/tftp");
        for bad in [
            "../etc/passwd",
            "a/../../x",
            "..\\..\\windows\\win.ini",
            "C:\\Windows\\win.ini",
            "C:/x",
            "file.txt:stream",
            "..",
        ] {
            assert_eq!(resolve_path(root, bad), Err(PathError::Traversal), "{bad}");
        }
        assert_eq!(resolve_path(root, "/"), Err(PathError::Empty));
        assert_eq!(resolve_path(root, "./"), Err(PathError::Empty));
        assert_eq!(resolve_path(root, "a\0b"), Err(PathError::InvalidCharacter));
    }
}
