//! Lokalt skal via pseudoterminal (ConPTY på Windows).

use crate::{ConnectParams, SessionCommand, SessionEvent, SessionIo};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::io::{Read, Write};

/// Standardskal: PowerShell om det finns, annars `%COMSPEC%`.
pub fn default_shell() -> String {
    #[cfg(windows)]
    {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let ps = format!(r"{system_root}\System32\WindowsPowerShell\v1.0\powershell.exe");
        if std::path::Path::new(&ps).exists() {
            return ps;
        }
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into())
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
    }
}

pub(crate) async fn run(params: ConnectParams, mut io: SessionIo) -> Result<(), String> {
    let s = &params.settings;
    let shell = s.shell_path.clone().filter(|p| !p.is_empty()).unwrap_or_else(default_shell);
    io.status(format!("Startar {shell}"));

    let pty = native_pty_system()
        .openpty(PtySize { rows: params.rows, cols: params.cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| format!("Kunde inte skapa pseudoterminal: {e}"))?;
    let mut cmd = CommandBuilder::new(&shell);
    cmd.args(&s.shell_args);
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        cmd.cwd(home);
    }
    cmd.env("TERM", &s.terminal.emulation);
    let mut child = pty.slave.spawn_command(cmd).map_err(|e| format!("Kunde inte starta {shell}: {e}"))?;
    drop(pty.slave);

    let mut reader = pty.master.try_clone_reader().map_err(|e| e.to_string())?;
    let mut writer = pty.master.take_writer().map_err(|e| e.to_string())?;
    let events = io.events.clone();
    let reader_thread = std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if events.send(SessionEvent::Data(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let _ = io.events.send(SessionEvent::Connected);

    let mut tick = tokio::time::interval(std::time::Duration::from_millis(200));
    loop {
        tokio::select! {
            cmd = io.commands.recv() => match cmd {
                Some(SessionCommand::Input(bytes)) => {
                    writer.write_all(&bytes).map_err(|e| e.to_string())?;
                    writer.flush().ok();
                }
                Some(SessionCommand::Resize { cols, rows }) => {
                    let _ = pty.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
                }
                Some(SessionCommand::Special(_)) => {}
                Some(SessionCommand::Close) | None => {
                    let _ = child.kill();
                    return Ok(());
                }
            },
            _ = tick.tick() => {
                if let Ok(Some(status)) = child.try_wait() {
                    // Ge läsartråden en chans att leverera sista utdata.
                    drop(writer);
                    drop(pty.master);
                    let _ = tokio::task::spawn_blocking(move || reader_thread.join()).await;
                    io.status(format!("Skalet avslutades ({})", status.exit_code()));
                    return Ok(());
                }
            }
        }
    }
}
