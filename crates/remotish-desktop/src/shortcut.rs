//! "Skapa genväg": för varje markerat objekt en genväg på
//! skrivbordet (`Environment.GetFolderPath(Desktop)`) med objektets namn (`<namn>.lnk`), som startar
//! programmet med `-connect:<objektets id>`, beskrivningen "Connect <namn>" och programmets ikon
//! (`IShellLink` + `IPersistFile.Save`).
//!
//! Remotish skapar genvägen med Windows egen `WScript.Shell`-komponent (samma `IShellLink`) i en dold
//! PowerShell (`CREATE_NO_WINDOW`; värdena går via miljövariabler, inte på kommandoraden), och
//! ansluter när programmet startas med `-connect:<id>`. `REMOTISH_SHORTCUT_DIR` ersätter skrivbordet
//! (helhetstesterna).

use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Argumentet som genvägarna har (`"-connect:" + objektets id`).
pub const CONNECT_ARG: &str = "-connect:";

/// Anslutningen i programmets argument (`-connect:<id>`), om den finns.
pub fn startup_connect_arg(args: impl IntoIterator<Item = String>) -> Option<Uuid> {
    args.into_iter().find_map(|a| {
        let rest = a.get(..CONNECT_ARG.len()).filter(|p| p.eq_ignore_ascii_case(CONNECT_ARG)).map(|_| &a[CONNECT_ARG.len()..])?;
        Uuid::parse_str(rest.trim().trim_matches('"')).ok()
    })
}

/// Filnamnet för genvägen: objektets namn utan tecken som Windows inte tillåter.
pub fn file_name(text: &str) -> String {
    let clean: String = text.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches('.').to_string();
    format!("{}.lnk", if clean.is_empty() { "Remotish".into() } else { clean })
}

/// Katalogen där genvägar skapas: `REMOTISH_SHORTCUT_DIR`, annars skrivbordet (tas fram av PowerShell).
pub fn target_dir() -> Option<PathBuf> {
    std::env::var_os("REMOTISH_SHORTCUT_DIR").map(PathBuf::from)
}

/// Skapar genvägen. `dir` None = skrivbordet.
pub fn create(dir: Option<&Path>, text: &str, id: Uuid, exe: &Path) -> Result<PathBuf, String> {
    use std::process::{Command, Stdio};
    let script = "$ErrorActionPreference = 'Stop'\n\
        $dir = if ($env:REMOTISH_LNK_DIR) { $env:REMOTISH_LNK_DIR } else { [Environment]::GetFolderPath('Desktop') }\n\
        $path = Join-Path $dir $env:REMOTISH_LNK_NAME\n\
        $s = (New-Object -ComObject WScript.Shell).CreateShortcut($path)\n\
        $s.TargetPath = $env:REMOTISH_LNK_TARGET\n\
        $s.Arguments = $env:REMOTISH_LNK_ARGS\n\
        $s.Description = $env:REMOTISH_LNK_DESC\n\
        $s.IconLocation = $env:REMOTISH_LNK_TARGET\n\
        $s.WorkingDirectory = Split-Path -Parent $env:REMOTISH_LNK_TARGET\n\
        $s.Save()\n\
        Write-Output $path\n";
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .env("REMOTISH_LNK_DIR", dir.map(|d| d.as_os_str().to_owned()).unwrap_or_default())
        .env("REMOTISH_LNK_NAME", file_name(text))
        .env("REMOTISH_LNK_TARGET", exe)
        .env("REMOTISH_LNK_ARGS", format!("{CONNECT_ARG}{id}"))
        .env("REMOTISH_LNK_DESC", format!("Connect {text}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: inget konsolfönster.
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| format!("PowerShell kunde inte startas: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Genvägen kunde inte skapas: {}", err.lines().find(|l| !l.trim().is_empty()).unwrap_or("okänt fel").trim()));
    }
    let path = String::from_utf8_lossy(&out.stdout).lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_string();
    Ok(PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_argument() {
        let id = Uuid::new_v4();
        assert_eq!(startup_connect_arg(["remotish.exe".to_string(), format!("-connect:{id}")]), Some(id));
        assert_eq!(startup_connect_arg(["x".to_string(), format!("-Connect:\"{id}\"")]), Some(id));
        assert_eq!(startup_connect_arg(["x".to_string(), "-connect:nej".to_string()]), None);
        assert_eq!(startup_connect_arg(["x".to_string()]), None);
    }

    #[test]
    fn file_names() {
        assert_eq!(file_name("srv01"), "srv01.lnk");
        assert_eq!(file_name("a/b:c?"), "a_b_c_.lnk");
        assert_eq!(file_name(" . "), "Remotish.lnk");
    }

    /// Skapar en riktig genväg i en tillfällig katalog och kontrollerar att filen finns.
    #[cfg(windows)]
    #[test]
    fn creates_lnk_in_directory() {
        let dir = std::env::temp_dir().join(format!("remotish-lnk-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = std::env::current_exe().unwrap();
        let p = create(Some(&dir), "srv 01", Uuid::nil(), &exe).unwrap();
        assert_eq!(p, dir.join("srv 01.lnk"));
        assert!(std::fs::metadata(&p).unwrap().len() > 0);
        let bytes = std::fs::read(&p).unwrap();
        // MS-SHLLINK: huvudet börjar med storleken 0x4C.
        assert_eq!(&bytes[..4], &[0x4C, 0, 0, 0]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
