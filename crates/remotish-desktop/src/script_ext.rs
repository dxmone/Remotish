//! Resten av crt-skript-API:ts objektmodell i appen (`ScriptHost::ext`, se
//! `remotish_pyscript::ext_names`): Session (`Lock`, `Log`, `Path`, `SetStatusText` …), Tab
//! (`Clone`, `Close`, `Caption` …), `crt.CommandWindow`, `crt.FileTransfer` (X/Ymodem, Kermit)
//! och `SessionConfiguration` med API:ts alternativnamn.

use crate::controller::Controller;
use remotish_core::{ConnectionSettings, NodeType, Protocol};
use remotish_pyscript::{ExtValue, ext_names as n};
use remotish_session::manager::{SendTarget, SessionId};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use tauri::Emitter;

type Reply = Sender<Result<ExtValue, String>>;

/// Kommandofönstrets läge som skript ser det (`crt.CommandWindow`).
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandWindowState {
    pub text: String,
    pub visible: bool,
    pub send_to_all_sessions: bool,
    pub send_characters_immediately: bool,
}

/// Skriptens filöverföringsläge (`crt.FileTransfer`).
#[derive(Debug, Clone, Default)]
pub struct FileTransferState {
    pub upload_list: Vec<PathBuf>,
    pub zmodem_upload_ascii: bool,
}

fn flag(s: Option<&String>) -> bool {
    s.is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn arg(args: &[String], i: usize) -> String {
    args.get(i).cloned().unwrap_or_default()
}

/// Skript-API:ts emuleringsnamn ↔ terminaltypen som Remotish skickar.
fn emulation_name(term: &str) -> String {
    let t = term.to_ascii_lowercase();
    match t.as_str() {
        x if x.starts_with("xterm") => "Xterm".into(),
        "vt100" => "VT100".into(),
        "vt102" => "VT102".into(),
        "vt220" => "VT220".into(),
        "vt320" => "VT320".into(),
        "linux" => "Linux".into(),
        "ansi" => "ANSI".into(),
        "scoansi" => "SCO ANSI".into(),
        "wy50" | "wyse50" => "WYSE50".into(),
        "wy60" | "wyse60" => "WYSE60".into(),
        "tvi910" => "TVI910".into(),
        "tvi925" => "TVI925".into(),
        "tn3270" => "TN3270".into(),
        _ => term.to_string(),
    }
}

fn emulation_term(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "xterm" => "xterm-256color".into(),
        "sco ansi" | "scoansi" => "scoansi".into(),
        "wyse50" => "wy50".into(),
        "wyse60" => "wy60".into(),
        other => other.to_string(),
    }
}

fn protocol_name(p: Protocol) -> &'static str {
    match p {
        Protocol::Ssh | Protocol::OpenSsh => "SSH2",
        Protocol::Ssh1 => "SSH1",
        Protocol::Telnet => "Telnet",
        Protocol::TelnetTls => "Telnet/SSL",
        Protocol::Rlogin => "RLogin",
        Protocol::Serial => "Serial",
        Protocol::Raw => "Raw",
        Protocol::LocalShell => "Local Shell",
        Protocol::Sftp => "SFTP",
        Protocol::Rdp | Protocol::FreeRdp => "RDP",
        _ => "",
    }
}

fn protocol_from(name: &str) -> Option<Protocol> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "ssh2" | "ssh" => Protocol::Ssh,
        "ssh1" => Protocol::Ssh1,
        "telnet" => Protocol::Telnet,
        "telnet/ssl" | "telnet/tls" => Protocol::TelnetTls,
        "rlogin" => Protocol::Rlogin,
        "serial" => Protocol::Serial,
        "raw" => Protocol::Raw,
        "local shell" => Protocol::LocalShell,
        "sftp" => Protocol::Sftp,
        "rdp" => Protocol::Rdp,
        _ => return None,
    })
}

fn csv(v: &[String]) -> ExtValue {
    ExtValue::Str(v.join(","))
}

fn list_from(v: &str) -> Vec<String> {
    v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn opt_str(v: &Option<String>) -> ExtValue {
    ExtValue::Str(v.clone().unwrap_or_default())
}

fn int(v: impl Into<i64>) -> ExtValue {
    ExtValue::Int(v.into())
}

/// Läser ett alternativ i skript-API:t (namnen i en sessions `.ini`-fil) ur Remotish inställningar.
pub fn get_option(s: &ConnectionSettings, name: &str) -> Result<ExtValue, String> {
    let t = &s.terminal;
    Ok(match name.trim().to_ascii_lowercase().as_str() {
        "hostname" => ExtValue::Str(s.host.clone()),
        "username" => opt_str(&s.username),
        "[ssh2] port" | "port" => int(s.effective_port().unwrap_or(0)),
        "protocol name" => ExtValue::Str(protocol_name(s.protocol).into()),
        "emulation" => ExtValue::Str(emulation_name(&t.emulation)),
        "rows" => int(t.rows),
        "cols" => int(t.cols),
        "scrollback" => int(t.scrollback as i64),
        "log filename v2" | "log filename" => opt_str(&t.log_file),
        "start log upon connect" => ExtValue::Int(i64::from(t.log_file.as_deref().is_some_and(|f| !f.is_empty()))),
        "append log" => int(i64::from(!t.log_overwrite)),
        "raw log" => int(i64::from(t.log_raw)),
        "new log file at midnight" => int(i64::from(t.log_new_at_midnight)),
        "log only custom" => int(i64::from(t.log_only_custom)),
        "custom log message connect" => opt_str(&t.log_on_connect),
        "custom log message disconnect" => opt_str(&t.log_on_disconnect),
        "custom log message each line" => opt_str(&t.log_each_line),
        "color scheme" => opt_str(&t.color_scheme),
        // Det riktiga namnet är "Answerback" (med "Use Answerback"), se crt_xml.rs; "Answerback String"
        // finns kvar för äldre skript.
        "answerback" | "answerback string" => opt_str(&t.answerback),
        "use answerback" => int(i64::from(t.answerback.as_deref().is_some_and(|a| !a.is_empty()))),
        "output transformer name" => ExtValue::Str(t.encoding.clone().unwrap_or_else(|| "UTF-8".into())),
        "auto reconnect" => int(i64::from(t.auto_reconnect)),
        "idle check" => int(i64::from(t.anti_idle_interval > 0)),
        "idle string" => opt_str(&t.anti_idle),
        "idle timeout" => int(t.anti_idle_interval),
        "local echo" => int(i64::from(t.local_echo)),
        "forward x11" => int(i64::from(s.ssh.x11_forwarding)),
        "enable agent forwarding" => int(i64::from(s.ssh.agent_forwarding)),
        "cipher list" => csv(&s.ssh.ciphers),
        "mac list" => csv(&s.ssh.macs),
        "key exchange algorithms" => csv(&s.ssh.kex),
        "host key algorithms" => csv(&s.ssh.host_key_algorithms),
        "identity filename v2" => opt_str(&s.identity_file),
        "com port" => ExtValue::Str(s.serial.port.clone()),
        "baud rate" => int(s.serial.baud_rate),
        "shell path" => opt_str(&s.shell_path),
        // Close/Clear on disconnect och Logon Actions (crt_ui.rs).
        "close on disconnect" => int(i64::from(t.close_on_disconnect)),
        "clear on disconnect" => int(i64::from(t.clear_on_disconnect)),
        "send initial carriage return" => int(i64::from(s.logon.initial_cr)),
        "use script file" => int(i64::from(s.logon.script.as_deref().is_some_and(|f| !f.is_empty()))),
        "script filename v2" => opt_str(&s.logon.script),
        "script arguments" => opt_str(&s.logon.script_args),
        "is session" => int(1),
        _ => return Err(format!("Okänt alternativ: {name}")),
    })
}

/// Sätter ett alternativ i skript-API:t i Remotish inställningar.
pub fn set_option(s: &mut ConnectionSettings, name: &str, value: &str) -> Result<(), String> {
    let num = || value.trim().parse::<i64>().map_err(|_| format!("{name}: {value} är inget tal"));
    let b = || num().map(|v| v != 0);
    let opt = || Some(value.to_string()).filter(|v| !v.is_empty());
    let t = &mut s.terminal;
    match name.trim().to_ascii_lowercase().as_str() {
        "hostname" => s.host = value.to_string(),
        "username" => s.username = opt(),
        "[ssh2] port" | "port" => s.port = Some(u16::try_from(num()?).map_err(|_| format!("Ogiltig port: {value}"))?),
        "protocol name" => s.protocol = protocol_from(value).ok_or_else(|| format!("Okänt protokoll: {value}"))?,
        "emulation" => t.emulation = emulation_term(value),
        "rows" => t.rows = num()?.clamp(5, 500) as u16,
        "cols" => t.cols = num()?.clamp(20, 1000) as u16,
        "scrollback" => t.scrollback = num()?.clamp(0, 1_000_000) as usize,
        "log filename v2" | "log filename" => t.log_file = opt(),
        "append log" => t.log_overwrite = !b()?,
        "raw log" => t.log_raw = b()?,
        "new log file at midnight" => t.log_new_at_midnight = b()?,
        "log only custom" => t.log_only_custom = b()?,
        "custom log message connect" => t.log_on_connect = opt(),
        "custom log message disconnect" => t.log_on_disconnect = opt(),
        "custom log message each line" => t.log_each_line = opt(),
        "color scheme" => t.color_scheme = opt(),
        "answerback" | "answerback string" => t.answerback = opt(),
        "output transformer name" => t.encoding = opt(),
        "auto reconnect" => t.auto_reconnect = b()?,
        "idle string" => t.anti_idle = opt(),
        "idle timeout" => t.anti_idle_interval = num()?.max(0) as u32,
        "local echo" => t.local_echo = b()?,
        "forward x11" => s.ssh.x11_forwarding = b()?,
        "enable agent forwarding" => s.ssh.agent_forwarding = b()?,
        "cipher list" => s.ssh.ciphers = list_from(value),
        "mac list" => s.ssh.macs = list_from(value),
        "key exchange algorithms" => s.ssh.kex = list_from(value),
        "host key algorithms" => s.ssh.host_key_algorithms = list_from(value),
        "identity filename v2" => s.identity_file = opt(),
        "com port" => s.serial.port = value.to_string(),
        "baud rate" => s.serial.baud_rate = num()?.max(1) as u32,
        "shell path" => s.shell_path = opt(),
        "close on disconnect" => t.close_on_disconnect = b()?,
        "clear on disconnect" => t.clear_on_disconnect = b()?,
        "send initial carriage return" => s.logon.initial_cr = b()?,
        // Skriptet används när filnamnet är satt; "Use Script File" = 0 tar bort det.
        "use script file" => {
            if !b()? {
                s.logon.script = None;
            }
        }
        "script filename v2" => s.logon.script = opt(),
        "script arguments" => s.logon.script_args = opt(),
        _ => return Err(format!("Okänt alternativ: {name}")),
    }
    Ok(())
}

impl Controller {
    /// Utför en del av objektmodellen åt ett skript. Svaret skickas direkt, eller när en
    /// filöverföring är klar.
    pub fn script_ext(&mut self, sid: Option<SessionId>, name: &str, args: Vec<String>, reply: Reply) {
        // crt.Window, crt.Config, SendSpecial, ConnectSftp och VRALib:s värdnyckeldatabas (script_more.rs).
        if self.script_ext_more(sid, name, &args, &reply) {
            return;
        }
        if name == n::FILE_TRANSFER {
            let op = arg(&args, 0);
            if matches!(op.as_str(), "SendXmodem" | "ReceiveXmodem" | "SendYmodem" | "ReceiveYmodem" | "SendKermit" | "ReceiveKermit") {
                let Some(sid) = sid.or(self.extras.active_terminal) else {
                    let _ = reply.send(Err("Ingen aktiv session".into()));
                    return;
                };
                let path = Some(arg(&args, 1)).filter(|p| !p.is_empty()).map(PathBuf::from);
                let send = op.starts_with("Send");
                let proto = op.trim_start_matches("Send").trim_start_matches("Receive").to_ascii_lowercase();
                let paths = match (&path, send) {
                    (Some(p), true) => vec![p.clone()],
                    (None, true) => std::mem::take(&mut self.extras.script_ft.upload_list),
                    _ => Vec::new(),
                };
                if let Err(e) = self.xfer_start(sid, &proto, send, paths, if send { None } else { path }, Some(reply.clone())) {
                    let _ = reply.send(Err(e));
                }
                return;
            }
        }
        // Utskrift i en egen tråd; svaret kommer när den är klar (crt_ui.rs).
        if matches!(name, n::SCREEN_PRINT | n::SESSION_PRINT) {
            self.crt_script_print(sid, reply);
            return;
        }
        let r = self.script_ext_now(sid, name, &args);
        let _ = reply.send(r);
    }

    fn script_ext_now(&mut self, sid: Option<SessionId>, name: &str, args: &[String]) -> Result<ExtValue, String> {
        let need = || sid.ok_or_else(|| "Fliken finns inte".to_string());
        match name {
            n::SCREEN_PRINT | n::SESSION_PRINT => Err("Utskriften startas i script_ext (crt_ui.rs)".into()),
            "Screen.SendToScreen" => {
                let sid = need()?;
                let text = arg(args, 0);
                let t = self.terminals.get_mut(&sid).ok_or("Fliken finns inte")?;
                t.term.feed(text.as_bytes());
                t.output(text.as_bytes());
                Ok(ExtValue::None)
            }
            "Session.RemoteAddress" => Ok(ExtValue::Str(self.terminals.get(&need()?).map(|t| t.settings.host.clone()).unwrap_or_default())),
            n::SESSION_REMOTE_PORT => Ok(ExtValue::Int(self.terminals.get(&need()?).and_then(|t| t.settings.effective_port()).map(i64::from).unwrap_or(0))),
            n::SESSION_LOCAL_ADDRESS => {
                let t = self.terminals.get(&need()?).ok_or("Fliken finns inte")?;
                // Den lokala adressen mot värden (UDP-"anslutning" skickar inget).
                let addr = std::net::UdpSocket::bind("0.0.0.0:0")
                    .and_then(|s| s.connect((t.settings.host.as_str(), t.settings.effective_port().unwrap_or(22))).map(|_| s))
                    .and_then(|s| s.local_addr())
                    .map(|a| a.ip().to_string())
                    .unwrap_or_else(|_| "127.0.0.1".into());
                Ok(ExtValue::Str(addr))
            }
            n::SESSION_PATH | n::SESSION_LABEL => {
                let t = self.terminals.get(&need()?).ok_or("Fliken finns inte")?;
                if name == n::SESSION_LABEL {
                    return Ok(ExtValue::Str(t.title.clone()));
                }
                let vars = self.log_vars_for(need()?);
                Ok(ExtValue::Str(if vars.folder.is_empty() { vars.session } else { format!("{}\\{}", vars.folder, vars.session) }))
            }
            n::SESSION_LOCKED => Ok(ExtValue::Bool(self.terminals.get(&need()?).is_some_and(|t| t.ext.lock.is_some()))),
            n::SESSION_LOCK => self.lock_session(need()?, &arg(args, 0), flag(args.get(1))).map(|_| ExtValue::None),
            n::SESSION_UNLOCK => self.unlock_session(need()?, &arg(args, 0)).map(|_| ExtValue::None),
            n::SESSION_SET_STATUS_TEXT => {
                let sid = need()?;
                let text = arg(args, 0);
                if let Some(t) = self.terminals.get_mut(&sid) {
                    t.ext.status_text = Some(text.clone()).filter(|s| !s.is_empty());
                }
                self.emit_term_info(sid);
                self.set_status(text);
                Ok(ExtValue::None)
            }
            "Session.Logging" => Ok(ExtValue::Bool(self.terminals.get(&need()?).is_some_and(|t| t.log_path.is_some()))),
            "Session.LogFileName" => Ok(ExtValue::Str(self.terminals.get(&need()?).and_then(|t| t.ext.log_template.clone().or_else(|| t.settings.terminal.log_file.clone())).unwrap_or_default())),
            "Session.SetLogFileName" => {
                let t = self.terminals.get_mut(&need()?).ok_or("Fliken finns inte")?;
                t.ext.log_template = Some(arg(args, 0)).filter(|p| !p.is_empty());
                Ok(ExtValue::None)
            }
            "Session.Log" => {
                let sid = need()?;
                let (start, append, raw) = (flag(args.first()), flag(args.get(1)), flag(args.get(2)));
                if !start {
                    self.set_logging(sid, None, false)?;
                    return Ok(ExtValue::None);
                }
                let t = self.terminals.get(&sid).ok_or("Fliken finns inte")?;
                let template = t.ext.log_template.clone().or_else(|| t.settings.terminal.log_file.clone()).filter(|p| !p.is_empty()).ok_or("Session.Log: ange LogFileName först (sessionen har ingen loggfil)")?;
                let ts = t.settings.terminal.log_timestamps;
                let path = self.log_path_for(sid, &template);
                self.open_session_log(sid, &path, ts, Some(append), Some(raw))?;
                if let Some(t) = self.terminals.get_mut(&sid) {
                    t.ext.log_template = Some(template);
                }
                self.emit_term_info(sid);
                Ok(ExtValue::None)
            }
            n::TAB_CLOSE => {
                let sid = need()?;
                self.close_session(sid);
                let _ = self.app.emit("session-closed", sid);
                Ok(ExtValue::None)
            }
            n::TAB_CLONE => {
                let t = self.terminals.get(&need()?).ok_or("Fliken finns inte")?;
                let (title, settings, password, connection) = (t.title.clone(), t.settings.clone(), t.password.clone(), t.connection);
                let new = self.start(title, settings, password, connection)?.ok_or("Ingen flik öppnades")?;
                Ok(ExtValue::Int(new as i64))
            }
            n::TAB_SET_CAPTION | n::TAB_RESET_CAPTION => {
                let sid = need()?;
                let t = self.terminals.get_mut(&sid).ok_or("Fliken finns inte")?;
                let original = t.ext.caption.clone().unwrap_or_else(|| t.title.clone());
                if name == n::TAB_SET_CAPTION {
                    t.ext.caption = Some(original);
                    t.title = arg(args, 0);
                } else if let Some(o) = t.ext.caption.take() {
                    t.title = o;
                }
                self.emit_session(sid);
                self.emit_term_info(sid);
                Ok(ExtValue::None)
            }
            n::DIALOG_FILE_SAVE => {
                if std::env::var_os("REMOTISH_NO_NATIVE_DIALOGS").is_some() {
                    return Ok(ExtValue::Str(arg(args, 1)));
                }
                // Bakgrundsläget (helhetstester): aldrig en dialog, svaret från testkroken (crt_ui.rs).
                if let Some(answer) = crate::crt_ui::test_dialog_answer() {
                    return Ok(ExtValue::Str(answer.unwrap_or_default()));
                }
                let mut d = rfd::FileDialog::new().set_title(arg(args, 0)).set_file_name(arg(args, 1));
                // Filter i API:ts form: "Namn (*.txt)|*.txt||".
                let parts: Vec<String> = arg(args, 2).split('|').map(str::to_string).collect();
                for pair in parts.chunks(2) {
                    if let [label, pattern] = pair
                        && !label.is_empty()
                    {
                        let exts: Vec<String> = pattern.split(';').map(|p| p.trim().trim_start_matches("*.").to_string()).filter(|e| !e.is_empty() && e != "*").collect();
                        if !exts.is_empty() {
                            d = d.add_filter(label, &exts);
                        }
                    }
                }
                Ok(ExtValue::Str(d.save_file().map(|p| p.display().to_string()).unwrap_or_default()))
            }
            n::COMMAND_WINDOW_GET => {
                let c = &self.extras.command_window;
                Ok(match arg(args, 0).as_str() {
                    "Text" => ExtValue::Str(c.text.clone()),
                    "Visible" => ExtValue::Bool(c.visible),
                    "SendToAllSessions" => ExtValue::Bool(c.send_to_all_sessions),
                    "SendCharactersImmediately" => ExtValue::Bool(c.send_characters_immediately),
                    other => return Err(format!("CommandWindow.{other} finns inte")),
                })
            }
            n::COMMAND_WINDOW_SET => {
                let v = arg(args, 1);
                let c = &mut self.extras.command_window;
                match arg(args, 0).as_str() {
                    "Text" => c.text = v,
                    "Visible" => c.visible = flag(Some(&v)),
                    "SendToAllSessions" => c.send_to_all_sessions = flag(Some(&v)),
                    "SendCharactersImmediately" => c.send_characters_immediately = flag(Some(&v)),
                    other => return Err(format!("CommandWindow.{other} finns inte")),
                }
                let _ = self.app.emit("command-window", self.extras.command_window.clone());
                Ok(ExtValue::None)
            }
            n::COMMAND_WINDOW_SEND => {
                let c = self.extras.command_window.clone();
                let target = if c.send_to_all_sessions { SendTarget::All } else { SendTarget::One(sid.or(self.extras.active_terminal).ok_or("Ingen aktiv session")?) };
                let data = if c.send_characters_immediately { c.text.clone() } else { format!("{}\r", c.text) };
                let n = self.sessions.send(&target, data.as_bytes());
                self.extras.command_window.text.clear();
                let _ = self.app.emit("command-window", self.extras.command_window.clone());
                self.set_status(format!("Kommandofönstret: skickat till {n} session(er)"));
                Ok(ExtValue::None)
            }
            n::FILE_TRANSFER => match arg(args, 0).as_str() {
                "DownloadFolder" => Ok(ExtValue::Str(crate::prefs::download_dir().display().to_string())),
                "SetDownloadFolder" => {
                    let mut p = crate::prefs::load(&self.data_dir);
                    p.download_dir = Some(arg(args, 1)).filter(|d| !d.trim().is_empty());
                    crate::prefs::save(&self.data_dir, &p)?;
                    Ok(ExtValue::None)
                }
                "ZmodemUploadAscii" => Ok(ExtValue::Bool(self.extras.script_ft.zmodem_upload_ascii)),
                "SetZmodemUploadAscii" => {
                    self.extras.script_ft.zmodem_upload_ascii = flag(args.get(1));
                    Ok(ExtValue::None)
                }
                "AddToUploadList" => {
                    let p = PathBuf::from(arg(args, 1));
                    if !p.is_file() {
                        return Err(format!("AddToUploadList: {} finns inte", p.display()));
                    }
                    self.extras.script_ft.upload_list.push(p);
                    Ok(ExtValue::None)
                }
                "ClearUploadList" => {
                    self.extras.script_ft.upload_list.clear();
                    Ok(ExtValue::None)
                }
                other => Err(format!("FileTransfer.{other} finns inte")),
            },
            n::CONFIG_GET => {
                let settings = self.config_settings(sid, &arg(args, 0))?.1;
                get_option(&settings, &arg(args, 1))
            }
            n::CONFIG_SAVE | n::CONFIG_CONNECT => {
                let (item, mut settings, title) = self.config_settings(sid, &arg(args, 0))?;
                for pair in args[1.min(args.len())..].chunks(2) {
                    if let [k, v] = pair {
                        let v = match ExtValue::decode_arg(v) {
                            ExtValue::List(l) => l.join("\n"),
                            _ => v.clone(),
                        };
                        set_option(&mut settings, k, &v)?;
                    }
                }
                if name == n::CONFIG_SAVE {
                    let id = item.ok_or("Sessionen är inte sparad (snabbanslutning) och kan inte sparas")?;
                    self.require_edit(id, "ändra")?;
                    self.snapshot.set_connection_settings(id, &settings).map_err(|e| e.to_string())?;
                    self.persist();
                    // En öppen session med samma anslutning får de nya inställningarna vid återanslutning.
                    for t in self.terminals.values_mut().filter(|t| t.connection == Some(id)) {
                        t.settings = settings.clone();
                    }
                    Ok(ExtValue::None)
                } else {
                    let new = self.start(title, settings, None, item)?.ok_or("Ingen flik öppnades")?;
                    Ok(ExtValue::Int(new as i64))
                }
            }
            n::ACTIVE_PRINTER => self.crt_active_printer(args),
            other => Err(format!("{other} stöds inte")),
        }
    }

    /// Inställningarna för `crt.OpenSessionConfiguration(namn)` (sparad anslutning) eller
    /// `Session.Config` (fliken).
    fn config_settings(&self, sid: Option<SessionId>, name: &str) -> Result<(Option<uuid::Uuid>, ConnectionSettings, String), String> {
        if name.is_empty() {
            let t = self.terminals.get(&sid.ok_or("Fliken finns inte")?).ok_or("Fliken finns inte")?;
            return Ok((t.connection, t.settings.clone(), t.title.clone()));
        }
        // Namnet kan vara en sökväg i trädet (`Mapp/Session`).
        let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name);
        let item = self
            .snapshot
            .items
            .iter()
            .find(|i| i.node_type == NodeType::Connection && i.text.eq_ignore_ascii_case(leaf))
            .ok_or_else(|| format!("Sessionen finns inte: {name}"))?;
        let settings = self.effective_settings(item.id).ok_or("Anslutningen saknar inställningar")?;
        Ok((Some(item.id), settings, item.text.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_options_round_trip() {
        let mut s = ConnectionSettings { host: "sw01".into(), ..Default::default() };
        for (k, v) in [
            ("Hostname", "router2"),
            ("[SSH2] Port", "2222"),
            ("Protocol Name", "Telnet"),
            ("Emulation", "VT100"),
            ("Rows", "40"),
            ("Log Filename V2", "C:\\Loggar\\%S.log"),
            ("Append Log", "0"),
            ("Raw Log", "1"),
            ("Custom Log Message Each Line", "%h:%m:%s "),
            ("Auto Reconnect", "1"),
            ("Idle String", "\\r"),
            ("Idle Timeout", "60"),
            ("Cipher List", "aes256-ctr, aes128-ctr"),
            ("Forward X11", "1"),
            ("Output Transformer Name", "ISO-8859-1"),
        ] {
            set_option(&mut s, k, v).unwrap();
        }
        assert_eq!(get_option(&s, "hostname").unwrap(), ExtValue::Str("router2".into()));
        assert_eq!(get_option(&s, "Port").unwrap(), ExtValue::Int(2222));
        assert_eq!(get_option(&s, "Protocol Name").unwrap(), ExtValue::Str("Telnet".into()));
        assert_eq!(get_option(&s, "Emulation").unwrap(), ExtValue::Str("VT100".into()));
        assert_eq!(s.terminal.emulation, "vt100");
        assert_eq!(get_option(&s, "Append Log").unwrap(), ExtValue::Int(0));
        assert!(s.terminal.log_raw && s.terminal.auto_reconnect && s.ssh.x11_forwarding);
        assert_eq!(s.ssh.ciphers, vec!["aes256-ctr", "aes128-ctr"]);
        assert_eq!(get_option(&s, "Cipher List").unwrap(), ExtValue::Str("aes256-ctr,aes128-ctr".into()));
        assert_eq!(get_option(&s, "Start Log Upon Connect").unwrap(), ExtValue::Int(1));
        assert!(set_option(&mut s, "Rows", "många").unwrap_err().contains("inget tal"));
        assert!(get_option(&s, "Finns Inte").unwrap_err().contains("Okänt alternativ"));
        set_option(&mut s, "Emulation", "Xterm").unwrap();
        assert_eq!(s.terminal.emulation, "xterm-256color");
    }
}
