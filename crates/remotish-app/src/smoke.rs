//! Rökprov av hela appen.
//!
//! Med `REMOTISH_SMOKE_TEST=1` kör appen ett skriptat flöde genom samma kodvägar som UI:t
//! (redigering, sparning, terminalflikar, kommandofönster, loggning) i en tillfällig miljö
//! och avslutar med kod 0 om allt fungerade, annars 1.

use crate::app::{Backend, RemotishApp, Tab};
use crate::editor::EditResult;
use remotish_core::settings::CredentialSettings;
use remotish_core::{ConnectionSettings, Protocol, ids};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

/// VBScript (crt-skript-API:t) för rökprovet: skickar ett eko till varje ansluten flik.
/// `%COMPUTERNAME:~0,0%` gör att bara utdatat (inte kommandoraden) innehåller `VBS_OK`.
const SMOKE_VBS: &str = r#"# $language = "VBScript"
# $interface = "1.0"
Sub Main
    For i = 1 To crt.GetTabCount
        Set t = crt.GetTab(i)
        If t.Session.Connected Then t.Screen.Send "echo VBS_%COMPUTERNAME:~0,0%OK" & vbCr
    Next
End Sub
"#;

pub struct Smoke {
    pub dir: PathBuf,
    step: usize,
    started: Instant,
    step_started: Instant,
    folder: Uuid,
    conn: Uuid,
    sessions: Vec<u64>,
    log: PathBuf,
    remote: Option<u64>,
    inject_key: bool,
    zm_expected: Vec<u8>,
    rec_started: Option<Instant>,
    py_expect: bool,
    vbs_expect: bool,
}

impl Smoke {
    pub fn from_env() -> Option<Self> {
        std::env::var_os("REMOTISH_SMOKE_TEST")?;
        let dir = std::env::temp_dir().join(format!("remotish-smoke-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).ok()?;
        let log = dir.join("session.log");
        Some(Self {
            dir,
            step: 0,
            started: Instant::now(),
            step_started: Instant::now(),
            folder: Uuid::nil(),
            conn: Uuid::nil(),
            sessions: Vec::new(),
            log,
            remote: None,
            inject_key: false,
            zm_expected: Vec::new(),
            rec_started: None,
            py_expect: false,
            vbs_expect: false,
        })
    }

    fn finish(&self, ctx: &egui::Context, result: Result<(), String>) {
        // Resultatet skrivs även till en fil (release-versionen har ingen konsol för stderr).
        if let Some(p) = std::env::var_os("REMOTISH_SMOKE_RESULT") {
            let text = match &result {
                Ok(()) => "OK".to_string(),
                Err(e) => format!("MISSLYCKADES i steg {}: {e}", self.step),
            };
            let _ = std::fs::write(p, text);
        }
        match result {
            Ok(()) => {
                eprintln!("RÖKPROV OK ({} ms)", self.started.elapsed().as_millis());
                EXIT_CODE.store(0, Ordering::SeqCst);
            }
            Err(e) => {
                eprintln!("RÖKPROV MISSLYCKADES i steg {}: {e}", self.step);
                EXIT_CODE.store(1, Ordering::SeqCst);
            }
        }
        let _ = std::fs::write(self.dir.join("result.txt"), format!("{:?}", EXIT_CODE.load(Ordering::SeqCst)));
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn next(&mut self) {
        self.step += 1;
        self.step_started = Instant::now();
        // Förloppsfil bredvid resultatfilen, så att ett hängt rökprov visar var det stannade.
        if let Some(p) = std::env::var_os("REMOTISH_SMOKE_RESULT") {
            let _ = std::fs::write(format!("{}.steg", p.to_string_lossy()), self.step.to_string());
        }
    }

    fn screen(app: &RemotishApp, sid: u64) -> String {
        app.terminals.get(&sid).map(|t| t.term.screen_text()).unwrap_or_default()
    }

    pub fn step(&mut self, app: &mut RemotishApp, ctx: &egui::Context) {
        ctx.request_repaint_after(Duration::from_millis(20));
        if self.step == usize::MAX {
            return;
        }
        // Besvara Python-skriptens dialoger som en användare skulle (prompt → kommando, Ja/Nej → Ja).
        while let Some(d) = app.py_dialogs.pop() {
            match d {
                crate::pyhost::PyDialog::Prompt { reply, .. } => {
                    // Avslutande CR: skriptet skickar bara "\n", som cmd i ConPTY inte kör.
                    let _ = reply.send(Some("echo PY_%COMPUTERNAME:~0,0%OK\r".into()));
                }
                crate::pyhost::PyDialog::Message { buttons, reply, .. } => {
                    let _ = reply.send(if buttons & 0xF == remotish_pyscript::consts::BUTTON_YESNO { remotish_pyscript::consts::IDYES } else { remotish_pyscript::consts::IDOK });
                }
            }
        }
        if self.inject_key {
            // En riktig tangenthändelse genom egui, som om användaren tryckte F9.
            ctx.input_mut(|i| {
                i.events.push(egui::Event::Key { key: egui::Key::F9, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE })
            });
            self.inject_key = false;
        }
        if self.started.elapsed() > Duration::from_secs(150) {
            let screens: Vec<String> = self.sessions.iter().map(|s| Self::screen(app, *s)).collect();
            self.finish(ctx, Err(format!("tidsgräns; status: {}; skriptlogg: {:?}; skärmar: {screens:?}", app.status, app.script_log)));
            self.step = usize::MAX;
            return;
        }
        match self.run(app) {
            Ok(true) => {
                self.finish(ctx, Ok(()));
                self.step = usize::MAX;
            }
            Ok(false) => {}
            Err(e) => {
                self.finish(ctx, Err(e));
                self.step = usize::MAX;
            }
        }
    }

    /// Kör nästa steg. `Ok(true)` när allt är klart.
    fn run(&mut self, app: &mut RemotishApp) -> Result<bool, String> {
        let check = |ok: bool, what: &str| if ok { Ok(()) } else { Err(what.to_string()) };
        match self.step {
            // Ny miljö har standardrotmapparna.
            0 => {
                check(matches!(app.backend, Backend::Local { .. }), "lokal miljö väntades")?;
                check(app.snapshot.items.iter().filter(|i| i.parent_id.is_nil()).count() == 6, "sex rotmappar väntades")?;
                self.next();
            }
            // Skapa mapp, inloggningsuppgift och anslutning via samma vägar som dialogerna.
            1 => {
                self.folder = app.snapshot.add_folder(ids::ROOT_CONNECTIONS, "Rökprov").map_err(|e| e.to_string())?;
                app.persist();
                let cred = app.apply_edit(EditResult::Credential {
                    id: None,
                    parent: ids::ROOT_CREDENTIALS,
                    name: "Testkonto".into(),
                    settings: CredentialSettings { username: "test".into(), ..Default::default() },
                    new_password: Some("hemligt".into()),
                })?;
                let c = app.snapshot.credential_settings(cred).ok_or("inloggningsuppgiften sparades inte")?;
                let protected = c.protected_password.ok_or("lösenordet skyddades inte")?;
                check(remotish_core::secret::unprotect_password(&protected).ok().as_deref() == Some("hemligt"), "DPAPI-rundtur")?;

                // Externt program (Ext. Application) som körs före anslutningen och skriver
                // anslutningens namn till en fil via variabeln %Name%.
                let marker = self.dir.join("prestart.txt");
                let mut vars = std::collections::BTreeMap::new();
                vars.insert("TEST".to_string(), "variabel-ok".to_string());
                app.snapshot.set_variables(&vars).map_err(|e| e.to_string())?;
                app.persist();
                let pre = app.apply_edit(EditResult::Application {
                    id: None,
                    parent: ids::ROOT_APPLICATIONS,
                    name: "Före-program".into(),
                    settings: remotish_core::extapp::ExtAppSettings {
                        filename: "cmd.exe".into(),
                        arguments: format!("/c echo %Name% %CUSTOM_TEST%> \"{}\"", marker.display()),
                        wait_for_exit: true,
                        ..Default::default()
                    },
                })?;
                let settings = ConnectionSettings {
                    pre_start_app: Some(pre),
                    protocol: Protocol::LocalShell,
                    shell_path: Some("cmd.exe".into()),
                    shell_args: vec!["/d".into(), "/q".into()],
                    logon_actions: vec![(">".into(), "echo LOGON_%COMPUTERNAME:~0,0%OK".into())],
                    terminal: remotish_core::settings::TerminalSettings {
                        keymap: vec![("F9".into(), "echo KEYMAP_%COMPUTERNAME:~0,0%OK\r".into())],
                        log_file: Some(self.log.display().to_string()),
                        log_timestamps: true,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                self.conn = app.apply_edit(EditResult::Connection {
                    id: None,
                    parent: self.folder,
                    name: "Lokal cmd".into(),
                    description: "skapad av rökprovet".into(),
                    settings: Box::new(settings),
                })?;
                app.open_tab(Tab::Item(self.conn));
                self.next();
            }
            // Två sessioner via Anslut.
            2 => {
                let before = app.terminals.len();
                app.connect_item(self.conn);
                app.connect_item(self.conn);
                check(app.terminals.len() == before + 2, &format!("två terminalflikar väntades: {}", app.status))?;
                let pre = std::fs::read_to_string(self.dir.join("prestart.txt")).unwrap_or_default();
                check(pre.trim() == "Lokal cmd variabel-ok", &format!("programmet före anslutning kördes inte rätt: {pre:?}"))?;
                self.sessions = app.sessions.ids();
                self.next();
            }
            // Vänta tills båda är anslutna och har visat en prompt.
            3 => {
                let ready = self.sessions.iter().all(|s| {
                    app.sessions.get(*s).is_some_and(|m| m.connected) && Self::screen(app, *s).contains('>')
                });
                if ready {
                    self.next();
                }
            }
            // Kommandofönstret skickar till alla sessioner.
            4 => {
                app.command_window = true;
                app.send_to_all = true;
                app.command = "echo SMOKE_%COMPUTERNAME:~0,0%OK".into();
                app.send_command();
                check(app.status == "Skickade till 2 session(er)", &app.status)?;
                app.buttons = vec![crate::buttons::CommandButton { label: "Test".into(), text: "echo BUTTON_%COMPUTERNAME:~0,0%OK\r".into(), to_all: true }];
                check(app.press_button(0) == 2, "knappen skickade inte till båda sessionerna")?;
                let first = self.sessions[0];
                let bundled = std::path::Path::new(r"C:\Program Files\VanDyke Software\SecureCRT\Scripts\SendCommandToAllTabs.py");
                if std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some() && !bundled.exists() {
                    return Err(format!("SecureCRT:s exempelskript saknas: {}", bundled.display()));
                }
                if let Ok(src) = std::fs::read_to_string(bundled) {
                    app.run_python("SendCommandToAllTabs.py".into(), bundled.to_path_buf(), src, Vec::new());
                    self.py_expect = true;
                }
                // VBScript i Windows egen motor genom samma värd (hoppas över om motorn saknas).
                if remotish_pyscript::vbscript_available() {
                    let path = self.dir.join("smoke.vbs");
                    std::fs::write(&path, SMOKE_VBS).map_err(|e| format!("kunde inte skriva smoke.vbs: {e}"))?;
                    app.run_python("smoke.vbs".into(), path, SMOKE_VBS.into(), Vec::new());
                    self.vbs_expect = true;
                }
                app.active_terminal = self.sessions.last().copied();
                self.inject_key = true;
                app.run_script(first, "Rökskript".into(), "send(\"echo SCRIPT_%COMPUTERNAME:~0,0%OK\r\"); if !wait_for(\"SCRIPT_OK\", 15) { throw \"inget svar\"; } log(\"klart\");".into());
                self.next();
            }
            5 => {
                if self.sessions.iter().all(|s| { let t = Self::screen(app, *s); t.contains("SMOKE_OK") && t.contains("LOGON_OK") && t.contains("BUTTON_OK") }) && self.sessions.last().is_some_and(|s| Self::screen(app, *s).contains("KEYMAP_OK")) && app.script_log.iter().any(|l| l == "Rökskript: klart") && (!self.py_expect || (self.sessions.iter().all(|s| Self::screen(app, *s).contains("PY_OK")) && app.script_log.iter().any(|l| l == "Skriptet SendCommandToAllTabs.py är klart"))) && (!self.vbs_expect || (self.sessions.iter().all(|s| Self::screen(app, *s).contains("VBS_OK")) && app.script_log.iter().any(|l| l == "Skriptet smoke.vbs är klart"))) {
                    self.next();
                }
            }
            // Loggfilen innehåller utdata med tidsstämpel.
            6 => {
                let log = std::fs::read_to_string(&self.log).unwrap_or_default();
                if log.contains("SMOKE_OK") {
                    let stamped = log.lines().any(|l| l.starts_with('[') && l.contains("] ") && l.contains("SMOKE_OK"));
                    check(stamped, &format!("tidsstämpel saknas i loggen: {log:?}"))?;
                    self.next();
                } else if self.step_started.elapsed() > Duration::from_secs(5) {
                    return Err(format!("loggen saknar utdata: {log:?}"));
                }
            }
            // Stäng sessionerna.
            7 => {
                for s in &self.sessions {
                    app.sessions.close(*s);
                    app.terminals.remove(s);
                }
                check(app.sessions.is_empty(), "sessionerna stängdes inte")?;
                self.next();
            }
            // Byt namn, flytta och ta bort, och läs tillbaka från disk.
            8 => {
                let sub = app.snapshot.add_folder(self.folder, "Undermapp").map_err(|e| e.to_string())?;
                app.snapshot.rename(self.conn, "Lokal cmd (ändrad)").map_err(|e| e.to_string())?;
                app.snapshot.move_item(self.conn, sub).map_err(|e| e.to_string())?;
                let tmp = app
                    .snapshot
                    .add_connection(sub, "Tillfällig", &ConnectionSettings { host: "x".into(), ..Default::default() })
                    .map_err(|e| e.to_string())?;
                app.snapshot.delete(tmp).map_err(|e| e.to_string())?;
                let fav = app.snapshot.add_favorite(self.conn).map_err(|e| e.to_string())?;
                check(app.snapshot.resolve_link(fav) == Some(self.conn), "favoriten pekar inte på anslutningen")?;
                app.persist();
                check(app.snapshot.search("ändrad").iter().any(|i| i.id == self.conn), "sök efter nytt namn")?;

                let path = match &app.backend {
                    Backend::Local { path, .. } => path.clone(),
                    _ => return Err("lokal miljö väntades".into()),
                };
                let reopened = remotish_store_local::LocalStore::open(&path).and_then(|s| s.load()).map_err(|e| e.to_string())?;
                let c = reopened.item(self.conn).ok_or("anslutningen saknas efter omladdning")?;
                check(c.text == "Lokal cmd (ändrad)" && c.parent_id == sub, "namn/flytt sparades inte")?;
                check(reopened.item(tmp).is_none(), "borttagen anslutning finns kvar")?;
                let s = reopened.connection_settings(self.conn).ok_or("inställningar saknas")?;
                check(s.protocol == Protocol::LocalShell && s.terminal.log_file.is_some(), "inställningar sparades inte")?;
                self.next();
            }
            // Snabbanslutning tolkas och RDP-fil skapas (utan att starta mstsc).
            9 => {
                let s = remotish_core::settings::parse_quick_connect("rdp://EXAMPLE\\test@srv01:3390").ok_or("snabbanslutning")?;
                let file = remotish_session::rdp::rdp_file(&s);
                check(file.contains("full address:s:srv01:3390") && file.contains("username:s:EXAMPLE\\test"), "rdp-fil")?;
                self.next();
            }
            // Grafiska flikar: VNC och inbäddad RDP mot riktiga servrar (när testmiljön finns).
            10 => {
                self.remote = None;
                let required = std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some();
                match std::env::var("REMOTISH_TEST_VNC").ok() {
                    Some(spec) => {
                        let p: Vec<&str> = spec.splitn(3, ',').collect();
                        let s = ConnectionSettings { protocol: Protocol::Vnc, host: p[0].into(), port: p[1].parse().ok(), ..Default::default() };
                        self.remote = app.start("VNC-test".into(), s, Some(p[2].into()), None);
                        check(self.remote.is_some(), "VNC-fliken öppnades inte")?;
                    }
                    None if required => return Err("REMOTISH_TEST_VNC saknas".into()),
                    None => {}
                }
                self.next();
            }
            11 | 13 => {
                let Some(id) = self.remote else {
                    self.next();
                    return Ok(false);
                };
                let rec_dir = self.dir.join("inspelning");
                let tab = app.remotes.get_mut(&id).ok_or("fliken försvann")?;
                if tab.closed {
                    return Err(format!("fjärrsessionen stängdes: {}", tab.status));
                }
                let drawn = tab.handle.framebuffer.lock().map(|f| f.width > 0 && f.non_black_pixels() > (f.width as usize * f.height as usize) / 10).unwrap_or(false);
                if tab.connected && drawn && tab.has_texture() {
                    // Spela in sessionen i drygt en sekund innan fliken stängs.
                    if !tab.recording() && self.rec_started.is_none() {
                        tab.start_recording(&rec_dir)?;
                        self.rec_started = Some(Instant::now());
                        return Ok(false);
                    }
                    if self.rec_started.is_some_and(|t| t.elapsed() < Duration::from_millis(1500)) {
                        return Ok(false);
                    }
                    let (fw, fh) = tab.handle.framebuffer.lock().map(|f| (f.width, f.height)).unwrap_or((0, 0));
                    let path = match tab.stop_recording() {
                        Some(Ok(p)) => p,
                        Some(Err(e)) => return Err(format!("inspelningen misslyckades: {e}")),
                        None => return Err("ingen inspelning pågick".into()),
                    };
                    let data = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let u32at = |i: usize| u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
                    let avih = data.windows(4).position(|w| w == b"avih").ok_or("avih saknas")?;
                    let (frames, w, h) = (u32at(avih + 24), u32at(avih + 40), u32at(avih + 44));
                    check(frames >= 4 && w == u32::from(fw) && h == u32::from(fh), &format!("inspelning: {frames} rutor, {w}x{h}"))?;
                    self.rec_started = None;
                    let tab = app.remotes.remove(&id).unwrap();
                    tab.handle.close();
                    self.remote = None;
                    self.next();
                } else if self.step_started.elapsed() > Duration::from_secs(40) {
                    return Err(format!("fjärrskrivbordet ritades inte i fliken: {}", tab.status));
                }
            }
            12 => {
                let required = std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some();
                match std::env::var("REMOTISH_TEST_RDP").ok() {
                    Some(spec) => {
                        check(remotish_session::rdp_helper::helper_path().is_some(), "remotish-rdp.exe hittades inte")?;
                        let p: Vec<&str> = spec.splitn(4, ',').collect();
                        let s = ConnectionSettings {
                            protocol: Protocol::Rdp,
                            host: p[0].into(),
                            port: p[1].parse().ok(),
                            username: Some(p[2].into()),
                            ..Default::default()
                        };
                        self.remote = app.start("RDP-test".into(), s, Some(p[3].into()), None);
                        check(self.remote.is_some(), "RDP-fliken öppnades inte")?;
                    }
                    None if required => return Err("REMOTISH_TEST_RDP saknas".into()),
                    None => {}
                }
                self.next();
            }
            // Rocket-filmiljö: öppna en kopia i appen, ändra och läs tillbaka.
            14 => {
                let required = std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some();
                if let Ok(spec) = std::env::var("REMOTISH_TEST_ROCKET_FILE") {
                    let (path, password) = spec.split_once('|').ok_or("sökväg|lösenord")?;
                    let copy = self.dir.join("rocket-settings.json");
                    std::fs::copy(path, &copy).map_err(|e| e.to_string())?;
                    app.open_rocket_file(copy.clone(), password)?;
                    check(matches!(app.backend, Backend::RocketFile { .. }), "Rocket-filmiljö väntades")?;
                    let id = app
                        .snapshot
                        .add_connection(ids::ROOT_CONNECTIONS, "Remotish i Rocket", &ConnectionSettings { host: "r1".into(), ..Default::default() })
                        .map_err(|e| e.to_string())?;
                    app.persist();
                    let back = remotish_store_rocket_file::RocketFileStore::open(&copy, password).map_err(|e| e.to_string())?.load();
                    check(back.connection_settings(id).is_some_and(|s| s.host == "r1"), "ändringen sparades inte i Rocket-filen")?;
                } else if required {
                    return Err("REMOTISH_TEST_ROCKET_FILE saknas".into());
                }
                self.next();
            }
            // SFTP-flik mot OpenSSH: ansluta, ladda upp, se filen, ladda ned och jämföra.
            15 => {
                let required = std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some();
                let Ok(spec) = std::env::var("REMOTISH_TEST_SSH") else {
                    if required {
                        return Err("REMOTISH_TEST_SSH saknas".into());
                    }
                    self.step = 19;
                    return Ok(false);
                };
                let p: Vec<&str> = spec.splitn(4, ',').collect();
                let s = ConnectionSettings {
                    protocol: Protocol::Sftp,
                    host: p[0].into(),
                    port: p[1].parse().ok(),
                    username: Some(p[2].into()),
                    ..Default::default()
                };
                self.remote = app.start("SFTP-test".into(), s, Some(p[3].into()), None);
                check(self.remote.is_some(), "SFTP-fliken öppnades inte")?;
                self.next();
            }
            16 => {
                let tab = app.sftps.get_mut(&self.remote.ok_or("ingen SFTP-flik")?).ok_or("SFTP-fliken försvann")?;
                if tab.status.starts_with("Fel") {
                    return Err(tab.status.clone());
                }
                if tab.is_connected() && !tab.busy && !tab.path.is_empty() {
                    let local = self.dir.join("sftp-smoke.txt");
                    std::fs::write(&local, b"Remotish SFTP").map_err(|e| e.to_string())?;
                    tab.upload(local);
                    self.next();
                } else if self.step_started.elapsed() > Duration::from_secs(20) {
                    return Err(format!("SFTP anslöt inte: {}", tab.status));
                }
            }
            17 => {
                let tab = app.sftps.get_mut(&self.remote.ok_or("ingen SFTP-flik")?).ok_or("SFTP-fliken försvann")?;
                if tab.status.starts_with("Fel") {
                    return Err(tab.status.clone());
                }
                if !tab.busy && tab.entries.iter().any(|e| e.name == "sftp-smoke.txt" && e.size == 13) {
                    tab.download("sftp-smoke.txt", self.dir.join("sftp-back.txt"));
                    self.next();
                } else if self.step_started.elapsed() > Duration::from_secs(20) {
                    return Err(format!("uppladdad fil syns inte: {}", tab.status));
                }
            }
            18 => {
                let tab = app.sftps.get(&self.remote.ok_or("ingen SFTP-flik")?).ok_or("SFTP-fliken försvann")?;
                let back = self.dir.join("sftp-back.txt");
                if !tab.busy && std::fs::read(&back).ok().as_deref() == Some(b"Remotish SFTP".as_slice()) {
                    self.next();
                } else if self.step_started.elapsed() > Duration::from_secs(20) {
                    return Err(format!("nedladdning misslyckades: {}", tab.status));
                }
            }
            // Synk från KeePass (fixtur skapad av KeePassXC) genom appens dialogflöde.
            19 => {
                let kdbx = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../remotish-sync/tests/fixtures/v1.kdbx");
                app.sync.keepass.path = kdbx.display().to_string();
                app.sync.keepass.password = "Remotish-KP-4!".into();
                app.sync.keepass.folder_name = "KeePass-test".into();
                app.sync.start_keepass();
                self.next();
            }
            20 => {
                if app.status.starts_with("Synk misslyckades") {
                    return Err(app.status.clone());
                }
                if app.status.starts_with("Synk klar") {
                    let folder = app.snapshot.items.iter().find(|i| i.text == "KeePass-test").map(|i| i.id).ok_or("KeePass-mappen saknas")?;
                    let creds = app.snapshot.items.iter().filter(|i| i.node_type == remotish_core::NodeType::Credential).count();
                    check(creds > 0, "inga inloggningsuppgifter synkades")?;
                    check(app.snapshot.item(folder).is_some(), "mapp")?;
                    self.next();
                } else if self.step_started.elapsed() > Duration::from_secs(30) {
                    return Err(format!("KeePass-synk klar inte: {}", app.status));
                }
            }
            // Synk från Active Directory (Samba-DC i Docker) genom appens dialogflöde.
            21 => {
                let required = std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some();
                let Ok(spec) = std::env::var("REMOTISH_TEST_AD") else {
                    if required {
                        return Err("REMOTISH_TEST_AD saknas".into());
                    }
                    self.step = 23;
                    return Ok(false);
                };
                let p: Vec<&str> = spec.splitn(4, ',').collect();
                app.status.clear();
                app.sync.ad.url = p[0].into();
                app.sync.ad.user = p[1].into();
                app.sync.ad.password = p[2].into();
                app.sync.ad.base_dn = p[3].into();
                app.sync.ad.folder_name = "AD-test".into();
                app.sync.start_ad();
                self.next();
            }
            22 => {
                if app.status.starts_with("Synk misslyckades") {
                    return Err(app.status.clone());
                }
                if app.status.starts_with("Synk klar") {
                    let folder = app.snapshot.items.iter().find(|i| i.text == "AD-test").map(|i| i.id).ok_or("AD-mappen saknas")?;
                    let n = app.snapshot.tree(Uuid::nil()).len();
                    check(n > 10, &format!("för få objekt efter AD-synk: {n}"))?;
                    check(app.snapshot.items.iter().any(|i| i.parent_id == folder), "AD-mappen är tom")?;
                    self.next();
                } else if self.step_started.elapsed() > Duration::from_secs(30) {
                    return Err(format!("AD-synk klar inte: {}", app.status));
                }
            }
            // ZMODEM från en riktig `sz` (lrzsz i Docker) genom en Raw-session i appen.
            23 => {
                let required = std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some();
                let Ok(container) = std::env::var("REMOTISH_TEST_ZMODEM_CONTAINER") else {
                    if required {
                        return Err("REMOTISH_TEST_ZMODEM_CONTAINER saknas".into());
                    }
                    self.step = 25;
                    return Ok(false);
                };
                let docker = |args: &[&str]| std::process::Command::new("docker").args(args).output().map_err(|e| e.to_string());
                let prep = docker(&["exec", &container, "sh", "-c", "head -c 150000 /dev/urandom > /tmp/remotish-zm.bin"])?;
                check(prep.status.success(), "kunde inte skapa testfil i containern")?;
                // Hämta facit med `docker cp` (binärsäkert, till skillnad från stdout från `docker exec`).
                let local = self.dir.join("zm-facit.bin");
                let cp = docker(&["cp", &format!("{container}:/tmp/remotish-zm.bin"), &local.display().to_string()])?;
                check(cp.status.success(), &format!("docker cp misslyckades: {}", String::from_utf8_lossy(&cp.stderr)))?;
                self.zm_expected = std::fs::read(&local).map_err(|e| e.to_string())?;
                check(self.zm_expected.len() == 150_000, &format!("testfilen har fel storlek: {}", self.zm_expected.len()))?;
                // Brygga: TCP ↔ `docker exec -i <container> sz -b fil`.
                let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
                let port = listener.local_addr().map_err(|e| e.to_string())?.port();
                std::thread::spawn(move || {
                    let Ok((sock, _)) = listener.accept() else { return };
                    let Ok(mut child) = std::process::Command::new("docker")
                        .args(["exec", "-i", &container, "sz", "-b", "/tmp/remotish-zm.bin"])
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                    else {
                        return;
                    };
                    let (mut cin, mut cout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
                    let (mut rd, mut wr) = (sock.try_clone().unwrap(), sock);
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut rd, &mut cin);
                    });
                    let _ = std::io::copy(&mut cout, &mut wr);
                    let _ = child.wait();
                });
                app.download_dir = self.dir.join("zmodem");
                let s = ConnectionSettings { protocol: Protocol::Raw, host: "127.0.0.1".into(), port: Some(port), ..Default::default() };
                check(app.start("ZMODEM-test".into(), s, None, None).is_some(), "Raw-sessionen startade inte")?;
                self.next();
            }
            24 => {
                let got = std::fs::read(self.dir.join("zmodem").join("remotish-zm.bin")).unwrap_or_default();
                let busy = app.terminals.values().any(|t| t.zmodem.active());
                if !busy && got == self.zm_expected {
                    self.next();
                } else if self.step_started.elapsed() > Duration::from_secs(60) {
                    return Err(format!("ZMODEM-filen kom inte fram korrekt ({} av {} byte): {}", got.len(), self.zm_expected.len(), app.status));
                }
            }
            // TFTP-servern i appen mot en riktig busybox-tftp i Docker.
            25 => {
                let required = std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some();
                if std::env::var_os("REMOTISH_TEST_TFTP").is_none() {
                    if required {
                        return Err("REMOTISH_TEST_TFTP saknas".into());
                    }
                    return Ok(true);
                }
                let root = self.dir.join("tftproot");
                std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
                let content: Vec<u8> = (0..3000u32).map(|i| b'A' + (i % 26) as u8).collect();
                std::fs::write(root.join("config.txt"), &content).map_err(|e| e.to_string())?;
                let port = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| s.local_addr()).map_err(|e| e.to_string())?.port();
                app.tftp.root = root.display().to_string();
                app.tftp.port = port;
                app.tftp.single_port = true; // Docker Desktops UDP-proxy kräver svar från samma port
                let rt = app.runtime.handle().clone();
                app.tftp.start(&rt)?;
                let out = std::process::Command::new("docker")
                    .args(["run", "--rm", "busybox:latest", "sh", "-c", &format!("tftp -g -r config.txt -l /tmp/c host.docker.internal {port} && cat /tmp/c")])
                    .output()
                    .map_err(|e| e.to_string())?;
                app.tftp.stop(&rt);
                check(out.status.success(), &format!("busybox tftp misslyckades: {}", String::from_utf8_lossy(&out.stderr)))?;
                check(out.stdout == content, "TFTP-filen skiljer sig")?;
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}
