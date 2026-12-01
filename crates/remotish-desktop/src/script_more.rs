//! Fler delar av crt-skript-API:ts objektmodell i appen (`ScriptHost::ext`):
//!
//! - `crt.Window` (Window Object): rubrik, läge (0 dold, 1 normal, 2 minimerad, 3 maximerad),
//!   `Show`, `Activate` och `Active` på appens huvudfönster. I helhetstesternas bakgrundsläge
//!   (`REMOTISH_BACKGROUND_WINDOW=1`) får fönstret aldrig komma fram eller ta fokus: läget sparas
//!   då bara och rapporteras tillbaka, medan rubriken sätts på riktigt.
//! - `crt.Config` (GlobalConfiguration): globala alternativ med API:ts namn (som i `Global.ini`).
//! - VRALib:s `GlobalConfig.HostKeyDatabase`: appens `known_hosts`.
//! - `Screen.SendSpecial` med alla API:ts namn på tangentfunktioner
//!   (Menu, Scroll Bar, SSH, Telnet och VT).
//! - `Tab.ConnectSftp`: SFTP-fliken blir en skriptflik med en `sftp>`-kommandorad som skript kan
//!   skicka kommandon till och vänta på (`Screen.Send`/`WaitForString`).

use crate::controller::Controller;
use crate::scripts::TabInfo;
use remotish_core::Protocol;
use remotish_pyscript::{ExtValue, ext_names as n};
use remotish_session::SpecialCommand;
use remotish_session::manager::{SendTarget, SessionId};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager};

type Reply = Sender<Result<ExtValue, String>>;

fn arg(args: &[String], i: usize) -> String {
    args.get(i).cloned().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Screen.SendSpecial
// ---------------------------------------------------------------------------

/// Vad ett `SendSpecial`-namn gör.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    /// Skrivs bara till terminalen (rensa skärmen, återställ).
    Local(&'static [u8]),
    /// Tangentkoder till fjärrsidan (VT-funktionerna).
    Remote(&'static [u8]),
    /// Protokollkommando (Telnet `IAC …`, break).
    Command(SpecialCommand),
    /// Utförs av appen (flikar, anslutning, logg, inspelning …).
    App(&'static str),
    /// Utförs av webbvyn (kopiera, klistra in, sök, zooma, rulla …).
    Ui,
    /// Finns i skript-API:t men inte i Remotish; skälet ges som fel.
    Unsupported(&'static str),
}

/// Alla namn på tangentfunktioner i skript-API:t (och de äldre Telnet-namnen).
pub const SPECIAL_NAMES: &[&str] = &[
    "MENU_ADD_KEYWORD", "MENU_CLEAR_SCREEN", "MENU_CLEAR_SCREEN_AND_SCROLLBACK", "MENU_CLEAR_SCROLLBACK",
    "MENU_CLOSE_WINDOW", "MENU_CONNECT", "MENU_COPY", "MENU_COPY_PASTE", "MENU_DEBUG_LOG", "MENU_DISCONNECT",
    "MENU_DISCONNECT_ALL", "MENU_EXIT", "MENU_FIND", "MENU_GOTO_COMMAND_SESSION_WINDOW", "MENU_GOTO_CONNECT_BAR",
    "MENU_GOTO_SESSION_MANAGER", "MENU_LOG_SESSION", "MENU_NEW_WINDOW", "MENU_PASTE", "MENU_PRINT_AUTO",
    "MENU_PRINT_CANCEL", "MENU_PRINT_EJECT_PAGE", "MENU_PRINT_SCREEN", "MENU_PRINT_SELECTION", "MENU_QUICK_CONNECT",
    "MENU_RECEIVE_ASCII", "MENU_RECEIVE_KERMIT", "MENU_RECEIVE_XMODEM", "MENU_RECEIVE_YMODEM", "MENU_RECENT_1",
    "MENU_RECENT_2", "MENU_RECENT_3", "MENU_RECENT_4", "MENU_RECONNECT", "MENU_RECONNECT_ALL", "MENU_RESET",
    "MENU_SAVE_SETTINGS_NOW", "MENU_SCRIPT_CANCEL", "MENU_SCRIPT_CANCEL_RECORDING", "MENU_SCRIPT_RUN",
    "MENU_SCRIPT_START_RECORDING", "MENU_SCRIPT_STOP_RECORDING", "MENU_SELECT_ALL", "MENU_SEND_ASCII",
    "MENU_SEND_BINARY", "MENU_SEND_BREAK", "MENU_SEND_KERMIT", "MENU_SEND_XMODEM", "MENU_SEND_YMODEM",
    "MENU_SEND_ZMODEM", "MENU_TAB_1", "MENU_TAB_2", "MENU_TAB_3", "MENU_TAB_4", "MENU_TAB_5", "MENU_TAB_6",
    "MENU_TAB_7", "MENU_TAB_8", "MENU_TAB_9", "MENU_TAB_10", "MENU_TAB_CLONE", "MENU_TAB_CLONE_IN_NEW_WINDOW",
    "MENU_TAB_CLOSE", "MENU_TAB_CLOSE_ALL", "MENU_TAB_LOCK", "MENU_TAB_NEW", "MENU_TAB_NEW_SFTP", "MENU_TAB_NEXT",
    "MENU_TAB_PREV", "MENU_TAB_RENAME", "MENU_TAB_SECUREFX", "MENU_TAB_SEND_TO_NEW_WINDOW", "MENU_THEMES_AQUA",
    "MENU_THEMES_BLACK", "MENU_THEMES_BLUE", "MENU_THEMES_CARBON", "MENU_THEMES_NATIVE",
    "MENU_THEMES_OFFICE2010_BLUE", "MENU_THEMES_OFFICE2010_BLACK", "MENU_THEMES_OFFICE2010_SILVER",
    "MENU_THEMES_OFFICE2013", "MENU_THEMES_SHADED", "MENU_THEMES_SILVER", "MENU_THEMES_VS2013_BLUE",
    "MENU_THEMES_VS2013_DARK", "MENU_TOGGLE_ACTIVE_SESSIONS", "MENU_TOGGLE_ALPHA_TRANSPARENCY",
    "MENU_TOGGLE_ALWAYS_ON_TOP", "MENU_TOGGLE_BUTTON_BAR", "MENU_TOGGLE_COMMAND_MANAGER",
    "MENU_TOGGLE_COMMAND_WINDOW", "MENU_TOGGLE_CONNECT_BAR", "MENU_TOGGLE_FULL_SCREEN", "MENU_TOGGLE_HEX_VIEW",
    "MENU_TOGGLE_HORZ_SCROLLBAR", "MENU_TOGGLE_MENU_BAR", "MENU_TOGGLE_SEND_COMMANDS_TO_ALL_SESSIONS",
    "MENU_TOGGLE_SESSION_MANAGER", "MENU_TOGGLE_SESSION_TABS", "MENU_TOGGLE_STATUS_BAR", "MENU_TOGGLE_TOOLBAR",
    "MENU_TOGGLE_VERT_SCROLLBAR", "MENU_TOOLS_CREATE_PUBLIC_KEY", "MENU_TOOLS_CONVERT_PRIVATEKEY_TO_OPENSSH_FORMAT",
    "MENU_TOOLS_EXPORTPUBLICKEY_FROM_CERTIFICATE", "MENU_TOOLS_KEYMAP_EDITOR", "MENU_TOOLS_MANAGE_AGENT_KEYS",
    "MENU_TOOLS_PUBLIC_KEY_ASSISTANT", "MENU_TRACE_OPTIONS", "MENU_WINDOW_1", "MENU_WINDOW_2", "MENU_WINDOW_3",
    "MENU_WINDOW_4", "MENU_WINDOW_5", "MENU_WINDOW_6", "MENU_WINDOW_7", "MENU_WINDOW_8", "MENU_WINDOW_9",
    "MENU_WINDOW_0", "MENU_WINDOW_CASCADE", "MENU_WINDOW_NEXT", "MENU_WINDOW_PREV", "MENU_WINDOW_TABS",
    "MENU_WINDOW_TILE_HORZ", "MENU_WINDOW_TILE_VERT", "MENU_ZMODEM_ADD_FILE", "MENU_ZOOM_IN", "MENU_ZOOM_OUT",
    "SB_BEGIN", "SB_COLUMN_LEFT", "SB_COLUMN_RIGHT", "SB_END", "SB_HALF_PAGE_DOWN", "SB_HALF_PAGE_UP", "SB_LINE_DOWN",
    "SB_LINE_UP", "SB_PAGE_DOWN", "SB_PAGE_LEFT", "SB_PAGE_RIGHT", "SB_PAGE_UP", "SSH_BREAK", "SSH_CLOSE_SESSION",
    "SSH_FLUSH_AGENT", "SSH_NEW_SESSION", "SSH_NEXT_SESSION", "SSH_PREV_SESSION", "TN_ABORT_OUTPUT",
    "TN_ARE_YOU_THERE", "TN_BREAK", "TN_INTERRUPT_PROCESS", "TN_SYNCH", "TN_IP", "TN_AO", "TN_AYT", "TN_EC", "TN_EL",
    "VT_AUTO_PRINT", "VT_BREAK", "VT_CURSOR_DOWN", "VT_CURSOR_LEFT", "VT_CURSOR_RIGHT", "VT_CURSOR_UP", "VT_F6",
    "VT_F7", "VT_F8", "VT_F9", "VT_F10", "VT_F11", "VT_F12", "VT_F13", "VT_F14", "VT_F15", "VT_F16", "VT_F17",
    "VT_F18", "VT_F19", "VT_F20", "VT_FIND", "VT_HOLD_SCREEN", "VT_INSERT_HERE", "VT_INSERT", "VT_KEYPAD_0",
    "VT_KEYPAD_1", "VT_KEYPAD_2", "VT_KEYPAD_3", "VT_KEYPAD_4", "VT_KEYPAD_5", "VT_KEYPAD_6", "VT_KEYPAD_7",
    "VT_KEYPAD_8", "VT_KEYPAD8", "VT_KEYPAD_9", "VT_KEYPAD_COMMA", "VT_KEYPAD_ENTER", "VT_KEYPAD_MINUS",
    "VT_KEYPAD_PERIOD", "VT_NEXT_SCREEN", "VT_PF1", "VT_PF2", "VT_PF3", "VT_PF4", "VT_PREV_SCREEN",
    "VT_PRINT_SCREEN", "VT_REMOVE", "VT_SELECT",
];

/// Slår upp ett `SendSpecial`-namn (skiftlägesokänsligt; mellanslag och radbrytningar från
/// hjälpens tabell tas bort).
pub fn special(name: &str) -> Option<Special> {
    use Special::*;
    let n: String = name.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_uppercase();
    let telnet = |c| Command(SpecialCommand::Telnet(c));
    Some(match n.as_str() {
        "MENU_CLEAR_SCREEN" => Local(b"\x1b[2J\x1b[H"),
        "MENU_CLEAR_SCROLLBACK" => Local(b"\x1b[3J"),
        "MENU_CLEAR_SCREEN_AND_SCROLLBACK" => Local(b"\x1b[2J\x1b[3J\x1b[H"),
        "MENU_RESET" => Local(b"\x1bc"),
        "MENU_SEND_BREAK" | "TN_BREAK" | "VT_BREAK" | "SSH_BREAK" => Command(SpecialCommand::Break),
        "TN_INTERRUPT_PROCESS" | "TN_IP" => telnet(244),
        "TN_ABORT_OUTPUT" | "TN_AO" => telnet(245),
        "TN_ARE_YOU_THERE" | "TN_AYT" => telnet(246),
        "TN_EC" => telnet(247),
        "TN_EL" => telnet(248),
        // SYNCH = Data Mark (RFC 854).
        "TN_SYNCH" => telnet(242),
        "VT_CURSOR_UP" => Remote(b"\x1b[A"),
        "VT_CURSOR_DOWN" => Remote(b"\x1b[B"),
        "VT_CURSOR_RIGHT" => Remote(b"\x1b[C"),
        "VT_CURSOR_LEFT" => Remote(b"\x1b[D"),
        "VT_F6" => Remote(b"\x1b[17~"),
        "VT_F7" => Remote(b"\x1b[18~"),
        "VT_F8" => Remote(b"\x1b[19~"),
        "VT_F9" => Remote(b"\x1b[20~"),
        "VT_F10" => Remote(b"\x1b[21~"),
        "VT_F11" => Remote(b"\x1b[23~"),
        "VT_F12" => Remote(b"\x1b[24~"),
        "VT_F13" => Remote(b"\x1b[25~"),
        "VT_F14" => Remote(b"\x1b[26~"),
        "VT_F15" => Remote(b"\x1b[28~"),
        "VT_F16" => Remote(b"\x1b[29~"),
        "VT_F17" => Remote(b"\x1b[31~"),
        "VT_F18" => Remote(b"\x1b[32~"),
        "VT_F19" => Remote(b"\x1b[33~"),
        "VT_F20" => Remote(b"\x1b[34~"),
        "VT_FIND" => Remote(b"\x1b[1~"),
        "VT_INSERT_HERE" | "VT_INSERT" => Remote(b"\x1b[2~"),
        "VT_REMOVE" => Remote(b"\x1b[3~"),
        "VT_SELECT" => Remote(b"\x1b[4~"),
        "VT_PREV_SCREEN" => Remote(b"\x1b[5~"),
        "VT_NEXT_SCREEN" => Remote(b"\x1b[6~"),
        "VT_PF1" => Remote(b"\x1bOP"),
        "VT_PF2" => Remote(b"\x1bOQ"),
        "VT_PF3" => Remote(b"\x1bOR"),
        "VT_PF4" => Remote(b"\x1bOS"),
        "VT_KEYPAD_0" => Remote(b"0"),
        "VT_KEYPAD_1" => Remote(b"1"),
        "VT_KEYPAD_2" => Remote(b"2"),
        "VT_KEYPAD_3" => Remote(b"3"),
        "VT_KEYPAD_4" => Remote(b"4"),
        "VT_KEYPAD_5" => Remote(b"5"),
        "VT_KEYPAD_6" => Remote(b"6"),
        "VT_KEYPAD_7" => Remote(b"7"),
        // Hjälpen skriver "VT_KEYPAD8"; båda stavningarna fungerar.
        "VT_KEYPAD_8" | "VT_KEYPAD8" => Remote(b"8"),
        "VT_KEYPAD_9" => Remote(b"9"),
        "VT_KEYPAD_COMMA" => Remote(b","),
        "VT_KEYPAD_ENTER" => Remote(b"\r"),
        "VT_KEYPAD_MINUS" => Remote(b"-"),
        "VT_KEYPAD_PERIOD" => Remote(b"."),
        "MENU_DISCONNECT" | "MENU_DISCONNECT_ALL" | "MENU_RECONNECT" | "MENU_RECONNECT_ALL" | "MENU_TAB_CLONE"
        | "MENU_TAB_CLONE_IN_NEW_WINDOW" | "MENU_TAB_SEND_TO_NEW_WINDOW" | "MENU_TAB_CLOSE" | "MENU_CLOSE_WINDOW"
        | "SSH_CLOSE_SESSION" | "MENU_TAB_CLOSE_ALL" | "MENU_TAB_NEXT" | "SSH_NEXT_SESSION" | "MENU_TAB_PREV"
        | "SSH_PREV_SESSION" | "SSH_NEW_SESSION" | "MENU_TAB_NEW_SFTP" | "MENU_LOG_SESSION" | "MENU_DEBUG_LOG"
        | "MENU_SCRIPT_CANCEL" | "MENU_SCRIPT_START_RECORDING" | "MENU_SCRIPT_STOP_RECORDING"
        | "MENU_SCRIPT_CANCEL_RECORDING" | "MENU_SAVE_SETTINGS_NOW" | "MENU_EXIT" | "MENU_RECEIVE_KERMIT"
        | "MENU_RECEIVE_YMODEM" | "MENU_TOGGLE_SEND_COMMANDS_TO_ALL_SESSIONS" | "MENU_TOGGLE_COMMAND_WINDOW"
        | "MENU_PRINT_SCREEN" | "MENU_TOGGLE_ALWAYS_ON_TOP" => App(name_static(&n)?),
        t if t.starts_with("MENU_TAB_") && t[9..].parse::<u8>().is_ok_and(|i| (1..=10).contains(&i)) => App("MENU_TAB_N"),
        "MENU_COPY" | "MENU_COPY_PASTE" | "MENU_PASTE" | "MENU_SELECT_ALL" | "MENU_FIND" | "MENU_ZOOM_IN" | "MENU_ZOOM_OUT"
        | "SB_BEGIN" | "SB_END" | "SB_LINE_UP" | "SB_LINE_DOWN" | "SB_PAGE_UP" | "SB_PAGE_DOWN" | "SB_HALF_PAGE_UP"
        | "SB_HALF_PAGE_DOWN" | "MENU_TAB_LOCK" | "MENU_SEND_XMODEM" | "MENU_SEND_YMODEM" | "MENU_SEND_KERMIT"
        | "MENU_SEND_ZMODEM" | "MENU_ZMODEM_ADD_FILE" | "MENU_RECEIVE_XMODEM" | "MENU_PRINT_SELECTION" | "MENU_CONNECT"
        | "MENU_QUICK_CONNECT" | "MENU_TAB_NEW" | "MENU_SCRIPT_RUN" | "MENU_GOTO_CONNECT_BAR"
        | "MENU_GOTO_COMMAND_SESSION_WINDOW" | "MENU_TOGGLE_BUTTON_BAR" => Ui,
        "MENU_ADD_KEYWORD" => Unsupported("nyckelord läggs till i sessionens inställningar (Nyckelordsmarkering)"),
        "MENU_GOTO_SESSION_MANAGER" | "MENU_TOGGLE_SESSION_MANAGER" => Unsupported("anslutningsträdet visas alltid i Remotish"),
        "MENU_TOOLS_KEYMAP_EDITOR" => Unsupported("tangentmappningen redigeras i sessionens inställningar"),
        "MENU_TOGGLE_FULL_SCREEN" => Unsupported("helskärm väljs från fönstrets meny, inte från skript"),
        // Horisontell rullning: terminalen bryter alltid raderna (ingen horisontell rullningslist).
        "SB_COLUMN_LEFT" | "SB_COLUMN_RIGHT" | "SB_PAGE_LEFT" | "SB_PAGE_RIGHT" | "MENU_TOGGLE_HORZ_SCROLLBAR" => {
            Unsupported("terminalen i Remotish har ingen horisontell rullning")
        }
        "MENU_PRINT_AUTO" | "MENU_PRINT_CANCEL" | "MENU_PRINT_EJECT_PAGE" | "VT_AUTO_PRINT" | "VT_PRINT_SCREEN" => {
            Unsupported("genomgående utskrift (auto print) finns inte i Remotish; använd MENU_PRINT_SCREEN")
        }
        "MENU_SEND_ASCII" | "MENU_SEND_BINARY" | "MENU_RECEIVE_ASCII" => Unsupported("ASCII-/binärsändning av filer finns inte i Remotish"),
        "MENU_NEW_WINDOW" | "MENU_WINDOW_CASCADE" | "MENU_WINDOW_NEXT" | "MENU_WINDOW_PREV" | "MENU_WINDOW_TABS"
        | "MENU_WINDOW_TILE_HORZ" | "MENU_WINDOW_TILE_VERT" => Unsupported("Remotish har ett huvudfönster med flikar (ingen sida vid sida)"),
        t if t.starts_with("MENU_WINDOW_") && t[12..].parse::<u8>().is_ok() => Unsupported("Remotish har ett huvudfönster med flikar"),
        t if t.starts_with("MENU_RECENT_") => Unsupported("listan över senaste sessioner finns i startsidan, inte som meny"),
        t if t.starts_with("MENU_THEMES_") => Unsupported("Remotish har egna färgteman (Inställningar)"),
        "MENU_TAB_SECUREFX" => Unsupported("SecureFX finns inte; använd MENU_TAB_NEW_SFTP"),
        "MENU_TAB_RENAME" => Unsupported("byt namn med Tab.Caption = \"namn\""),
        "SSH_FLUSH_AGENT" | "MENU_TOOLS_MANAGE_AGENT_KEYS" => Unsupported("Remotish använder Pageant/OpenSSH-agenten direkt"),
        "MENU_TOOLS_CREATE_PUBLIC_KEY" | "MENU_TOOLS_CONVERT_PRIVATEKEY_TO_OPENSSH_FORMAT"
        | "MENU_TOOLS_EXPORTPUBLICKEY_FROM_CERTIFICATE" | "MENU_TOOLS_PUBLIC_KEY_ASSISTANT" => {
            Unsupported("nyckelverktygen finns inte i Remotish (använd ssh-keygen)")
        }
        "MENU_TRACE_OPTIONS" => Unsupported("protokollspårningen slås på per session i inställningarna"),
        "VT_HOLD_SCREEN" => Unsupported("Hold Screen finns inte i Remotish"),
        "MENU_TOGGLE_ACTIVE_SESSIONS" | "MENU_TOGGLE_ALPHA_TRANSPARENCY" | "MENU_TOGGLE_COMMAND_MANAGER"
        | "MENU_TOGGLE_CONNECT_BAR" | "MENU_TOGGLE_HEX_VIEW" | "MENU_TOGGLE_MENU_BAR" | "MENU_TOGGLE_SESSION_TABS"
        | "MENU_TOGGLE_STATUS_BAR" | "MENU_TOGGLE_TOOLBAR" | "MENU_TOGGLE_VERT_SCROLLBAR" => {
            Unsupported("den delen av fönstret går inte att dölja i Remotish")
        }
        _ => return None,
    })
}

/// Namnet som `&'static str` (för `Special::App`).
fn name_static(n: &str) -> Option<&'static str> {
    SPECIAL_NAMES.iter().find(|s| **s == n).copied()
}

// ---------------------------------------------------------------------------
// crt.Window
// ---------------------------------------------------------------------------

/// Fönstrets läge i bakgrundsläget (där fönstret aldrig får visas eller aktiveras).
struct BackgroundWindow {
    state: i64,
    active: bool,
}

/// Huvudfönstrets rubrik i `tauri.conf.json`.
const DEFAULT_CAPTION: &str = "Remotish";

/// Sätter rubriken som ett skript sparat (`crt.Window.Caption`) när appen startar.
pub fn apply_saved_caption(app: &tauri::AppHandle) {
    if let Some(c) = crate::prefs::load(&crate::controller::data_dir()).window_caption
        && let Some(w) = app.get_webview_window("main")
    {
        let _ = w.set_title(&c);
    }
}

static BACKGROUND: Mutex<BackgroundWindow> = Mutex::new(BackgroundWindow { state: 1, active: false });

/// Utför ett `Window.*`-anrop. Körs i en egen tråd: Tauris fönsteranrop väntar på
/// händelseslingan, och kontrollerns lås får inte hållas under tiden.
fn window_op(app: &tauri::AppHandle, data_dir: &std::path::Path, name: &str, args: &[String]) -> Result<ExtValue, String> {
    let win = app.get_webview_window("main").ok_or("Huvudfönstret finns inte")?;
    let background = crate::background_window();
    let mut bg = BACKGROUND.lock().unwrap_or_else(|e| e.into_inner());
    let e = |e: tauri::Error| e.to_string();
    match name {
        n::WINDOW_GET => Ok(match arg(args, 0).as_str() {
            "Caption" => ExtValue::Str(win.title().map_err(e)?),
            "State" if background => ExtValue::Int(bg.state),
            "State" => ExtValue::Int(if !win.is_visible().map_err(e)? {
                0
            } else if win.is_minimized().map_err(e)? {
                2
            } else if win.is_maximized().map_err(e)? {
                3
            } else {
                1
            }),
            "Active" if background => ExtValue::Bool(bg.active),
            "Active" => ExtValue::Bool(win.is_focused().map_err(e)?),
            other => return Err(format!("Window.{other} finns inte")),
        }),
        n::WINDOW_SET_CAPTION => {
            // Rubriken ändras även i bakgrundsläget: det flyttar eller aktiverar inte fönstret.
            // Som om den satts i de globala inställningarna sparas den och
            // gäller efter omstart; en tom rubrik återställer standardrubriken.
            let caption = arg(args, 0);
            let mut p = crate::prefs::load(data_dir);
            p.window_caption = Some(caption.clone()).filter(|c| !c.is_empty());
            crate::prefs::save(data_dir, &p)?;
            win.set_title(if caption.is_empty() { DEFAULT_CAPTION } else { &caption }).map_err(e)?;
            Ok(ExtValue::None)
        }
        n::WINDOW_SHOW => {
            let state: i64 = arg(args, 0).trim().parse().map_err(|_| format!("Window.Show: ogiltigt läge {}", arg(args, 0)))?;
            if !(0..=3).contains(&state) {
                return Err(format!("Window.Show: ogiltigt läge {state} (0–3)"));
            }
            if background {
                bg.state = state;
                if state == 0 || state == 2 {
                    bg.active = false;
                }
                return Ok(ExtValue::None);
            }
            match state {
                0 => win.hide().map_err(e)?,
                1 => {
                    win.show().map_err(e)?;
                    win.unminimize().map_err(e)?;
                    win.unmaximize().map_err(e)?;
                }
                2 => win.minimize().map_err(e)?,
                _ => {
                    win.show().map_err(e)?;
                    win.unminimize().map_err(e)?;
                    win.maximize().map_err(e)?;
                }
            }
            Ok(ExtValue::None)
        }
        n::WINDOW_ACTIVATE => {
            if background {
                if bg.state == 0 || bg.state == 2 {
                    bg.state = 1;
                }
                bg.active = true;
                return Ok(ExtValue::None);
            }
            win.show().map_err(e)?;
            win.unminimize().map_err(e)?;
            win.set_focus().map_err(e)?;
            Ok(ExtValue::None)
        }
        other => Err(format!("{other} stöds inte")),
    }
}

// ---------------------------------------------------------------------------
// crt.Config (GlobalConfiguration)
// ---------------------------------------------------------------------------

fn bool_val(v: &str) -> Result<bool, String> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "-1" => Ok(true),
        "0" | "false" | "" => Ok(false),
        other => other.parse::<i64>().map(|i| i != 0).map_err(|_| format!("{v} är inget tal")),
    }
}

// ---------------------------------------------------------------------------
// SFTP-flikens kommandorad för skript
// ---------------------------------------------------------------------------

/// Kommandoraden för en SFTP-flik (`sftp>`), som skript ser via `Screen`.
pub struct SftpConsole {
    line: String,
    /// Fjärrkatalogen och den lokala katalogen.
    cwd: String,
    local: PathBuf,
    /// Skärmens rader (för `Screen.Get`/`CurrentRow`).
    screen: Vec<String>,
}

/// Utdata till en SFTP-kommandorad: text som skrivs ut som den är och eventuellt ny fjärrkatalog.
/// Allt (även ekot) går genom kanalen så att ordningen bevaras och skripten matas från pumpen.
pub struct ScriptMoreState {
    consoles: HashMap<SessionId, SftpConsole>,
    tx: Sender<(SessionId, String, Option<String>)>,
    rx: Receiver<(SessionId, String, Option<String>)>,
}

impl Default for ScriptMoreState {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { consoles: HashMap::new(), tx, rx }
    }
}

const SFTP_PROMPT: &str = "sftp> ";
const SFTP_ROWS: usize = 24;

/// En fjärrsökväg relativt `cwd` (`.` och `..` löses upp).
fn remote_path(cwd: &str, p: &str) -> String {
    let p = p.trim();
    let mut parts: Vec<&str> = if p.starts_with('/') { Vec::new() } else { cwd.split('/').filter(|s| !s.is_empty()).collect() };
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Delar en kommandorad i ord; `"…"` håller ihop ord med mellanslag.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

fn file_name(p: &str) -> String {
    p.trim_end_matches('/').rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

/// Kör ett `sftp>`-kommando. Returnerar utdata och eventuellt ny fjärrkatalog.
async fn sftp_command(
    client: Arc<remotish_session::sftp::SftpClient>,
    cwd: String,
    local: PathBuf,
    line: String,
) -> (String, Option<String>) {
    let w = words(&line);
    let Some(cmd) = w.first().map(|c| c.to_ascii_lowercase()) else { return (String::new(), None) };
    let a = |i: usize| w.get(i).cloned().unwrap_or_default();
    let r: Result<(String, Option<String>), String> = async {
        Ok(match cmd.as_str() {
            "pwd" => (format!("Remote working directory: {cwd}"), None),
            "lpwd" => (format!("Local working directory: {}", local.display()), None),
            "cd" => {
                let p = remote_path(&cwd, &a(1));
                client.list(&p).await.map_err(|e| format!("cd: {p}: {e}"))?;
                (String::new(), Some(p))
            }
            "ls" | "dir" => {
                let p = if w.len() > 1 { remote_path(&cwd, &a(1)) } else { cwd.clone() };
                let list = client.list(&p).await.map_err(|e| format!("ls: {p}: {e}"))?;
                (list.iter().map(|e| if e.is_dir { format!("{}/", e.name) } else { e.name.clone() }).collect::<Vec<_>>().join("\r\n"), None)
            }
            "lls" | "ldir" => {
                let mut names: Vec<String> = std::fs::read_dir(&local)
                    .map_err(|e| format!("lls: {e}"))?
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned() + if e.path().is_dir() { "/" } else { "" })
                    .collect();
                names.sort();
                (names.join("\r\n"), None)
            }
            "mkdir" => {
                client.mkdir(&remote_path(&cwd, &a(1))).await.map_err(|e| format!("mkdir: {e}"))?;
                (String::new(), None)
            }
            "rmdir" | "rm" | "del" | "delete" => {
                client.remove(&remote_path(&cwd, &a(1)), cmd == "rmdir").await.map_err(|e| format!("{cmd}: {e}"))?;
                (String::new(), None)
            }
            "rename" | "mv" => {
                client.rename(&remote_path(&cwd, &a(1)), &remote_path(&cwd, &a(2))).await.map_err(|e| format!("{cmd}: {e}"))?;
                (String::new(), None)
            }
            "get" => {
                let remote = remote_path(&cwd, &a(1));
                let target = if w.len() > 2 { local.join(a(2)) } else { local.join(file_name(&remote)) };
                let n = client.download(&remote, &target).await.map_err(|e| format!("get: {e}"))?;
                (format!("Downloading {} from {remote} ({n} bytes)", file_name(&remote)), None)
            }
            "put" => {
                let src = local.join(a(1));
                let remote = if w.len() > 2 { remote_path(&cwd, &a(2)) } else { remote_path(&cwd, &file_name(&a(1))) };
                let n = client.upload(&src, &remote).await.map_err(|e| format!("put: {e}"))?;
                (format!("Uploading {} to {remote} ({n} bytes)", file_name(&a(1))), None)
            }
            "help" | "?" => ("Kommandon: pwd, cd, ls/dir, mkdir, rmdir, rm, rename/mv, get, put, lpwd, lcd, lls, exit".into(), None),
            other => return Err(format!("Okänt kommando: {other}")),
        })
    }
    .await;
    match r {
        Ok(v) => v,
        Err(e) => (e, None),
    }
}

impl Controller {
    /// Delar av objektmodellen som `script_more.rs` sköter. `true` = besvarad.
    pub fn script_ext_more(&mut self, sid: Option<SessionId>, name: &str, args: &[String], reply: &Reply) -> bool {
        let r = match name {
            n::WINDOW_GET | n::WINDOW_SET_CAPTION | n::WINDOW_SHOW | n::WINDOW_ACTIVATE => {
                let (app, name, args, reply) = (self.app.clone(), name.to_string(), args.to_vec(), reply.clone());
                let dir = self.data_dir.clone();
                let _ = std::thread::Builder::new().name("remotish-script-window".into()).spawn(move || {
                    let _ = reply.send(window_op(&app, &dir, &name, &args));
                });
                return true;
            }
            n::HOST_KEY_DATABASE => Ok(ExtValue::Str(self.known_hosts.display().to_string())),
            n::GLOBAL_CONFIG_GET => self.global_option(&arg(args, 0)),
            n::GLOBAL_CONFIG_SET => self.set_global_option(&arg(args, 0), &arg(args, 1)).map(|_| ExtValue::None),
            // Alternativen sparas direkt när de ändras.
            n::GLOBAL_CONFIG_SAVE => Ok(ExtValue::None),
            "Screen.SendSpecial" => match sid {
                Some(sid) => self.send_special(sid, &arg(args, 0)).map(|_| ExtValue::None),
                None => Err("Fliken finns inte".into()),
            },
            n::TAB_CONNECT_SFTP => match sid {
                Some(sid) => self.connect_sftp_tab(sid).map(|id| ExtValue::Int(id as i64)),
                None => Err("Fliken finns inte".into()),
            },
            _ => return false,
        };
        let _ = reply.send(r);
        true
    }

    /// `crt.Config.GetOption`: API:ts namn (som i `Global.ini`).
    fn global_option(&self, name: &str) -> Result<ExtValue, String> {
        let p = crate::prefs::load(&self.data_dir);
        let t = p.terminal.clone().unwrap_or_default();
        let b = |v: bool| ExtValue::Int(i64::from(v));
        Ok(match name.trim().to_ascii_lowercase().as_str() {
            "copy on select" => b(t.copy_on_select),
            "paste on right button" => b(t.paste_on_right_click),
            "paste on middle button" => b(false),
            "prompt on multi-line paste" => b(t.multiline_paste_confirm.is_some()),
            "prompt on multi-line paste lines" => ExtValue::Int(i64::from(t.multiline_paste_confirm.unwrap_or(1))),
            "quotation characters" => ExtValue::Str(t.quote_chars.clone().unwrap_or_else(|| "\"".into())),
            "insert pasted text between quotation characters" => b(t.quote_between.unwrap_or(true)),
            "download directory v2" | "default download directory v2" => ExtValue::Str(crate::prefs::download_dir().display().to_string()),
            "zmodem upload ascii" => b(self.extras.script_ft.zmodem_upload_ascii),
            "initial send commands to value" => ExtValue::Int(i64::from(self.extras.command_window.send_to_all_sessions)),
            _ => return Err(format!("Okänt globalt alternativ: {name}")),
        })
    }

    /// `crt.Config.SetOption`: ändringen gäller och sparas direkt.
    fn set_global_option(&mut self, name: &str, value: &str) -> Result<(), String> {
        let mut p = crate::prefs::load(&self.data_dir);
        let mut t = p.terminal.clone().unwrap_or_default();
        let key = name.trim().to_ascii_lowercase();
        match key.as_str() {
            "copy on select" => t.copy_on_select = bool_val(value)?,
            "paste on right button" => t.paste_on_right_click = bool_val(value)?,
            "paste on middle button" if !bool_val(value)? => {}
            "paste on middle button" => return Err("Paste On Middle Button stöds inte i Remotish (bara höger knapp)".into()),
            "prompt on multi-line paste" => t.multiline_paste_confirm = if bool_val(value)? { Some(t.multiline_paste_confirm.unwrap_or(1)) } else { None },
            "prompt on multi-line paste lines" => {
                t.multiline_paste_confirm = Some(value.trim().parse::<u32>().map_err(|_| format!("{name}: {value} är inget tal"))?.max(1))
            }
            "quotation characters" => t.quote_chars = Some(value.to_string()).filter(|v| !v.is_empty()),
            "insert pasted text between quotation characters" => t.quote_between = Some(bool_val(value)?),
            "download directory v2" | "default download directory v2" => p.download_dir = Some(value.to_string()).filter(|d| !d.trim().is_empty()),
            "zmodem upload ascii" => self.extras.script_ft.zmodem_upload_ascii = bool_val(value)?,
            "initial send commands to value" => {
                self.extras.command_window.send_to_all_sessions = value.trim() == "1";
                let _ = self.app.emit("command-window", self.extras.command_window.clone());
            }
            _ => return Err(format!("Okänt globalt alternativ: {name}")),
        }
        if p.terminal.as_ref() != Some(&t) {
            p.terminal = Some(t.clone());
            let _ = self.app.emit("term-prefs", t);
        }
        crate::prefs::save(&self.data_dir, &p)
    }

    /// `Screen.SendSpecial(namn)` på sessionen `sid`.
    pub fn send_special(&mut self, sid: SessionId, name: &str) -> Result<(), String> {
        let s = special(name).ok_or_else(|| format!("SendSpecial: okänt namn {name}"))?;
        match s {
            Special::Local(bytes) => {
                let t = self.terminals.get_mut(&sid).ok_or("Fliken finns inte")?;
                t.term.feed(bytes);
                t.output(bytes);
            }
            Special::Remote(bytes) => {
                if self.sessions.send(&SendTarget::One(sid), bytes) == 0 {
                    return Err("SendSpecial: sessionen är inte ansluten".into());
                }
            }
            Special::Command(cmd) => {
                let protocol = self.terminals.get(&sid).map(|t| t.protocol).ok_or("Fliken finns inte")?;
                let ok = match cmd {
                    SpecialCommand::Telnet(_) => matches!(protocol, Protocol::Telnet | Protocol::TelnetTls),
                    // SSH: kanalbegäran "break" (RFC 4335, vendor/russh).
                    SpecialCommand::Break => matches!(protocol, Protocol::Telnet | Protocol::TelnetTls | Protocol::Serial | Protocol::Ssh | Protocol::OpenSsh),
                };
                if !ok {
                    return Err(format!("SendSpecial({name}) kräver en Telnet-session{}", if cmd == SpecialCommand::Break { ", SSH-session eller seriell session" } else { "" }));
                }
                if !self.sessions.send_special(sid, cmd) {
                    return Err("SendSpecial: sessionen är inte ansluten".into());
                }
            }
            Special::App(action) => self.special_action(sid, action, name)?,
            Special::Ui => {
                let _ = self.app.emit("script-special", serde_json::json!({ "id": sid, "name": name.trim().to_ascii_uppercase() }));
            }
            Special::Unsupported(why) => return Err(format!("SendSpecial({name}): {why}")),
        }
        Ok(())
    }

    fn special_action(&mut self, sid: SessionId, action: &str, name: &str) -> Result<(), String> {
        let ids = self.terminal_ids();
        let pos = ids.iter().position(|i| *i == sid).unwrap_or(0);
        let activate = |c: &mut Controller, id: SessionId| {
            c.extras.active_terminal = Some(id);
            let _ = c.app.emit("activate-session", id);
        };
        match action {
            "MENU_DISCONNECT" => self.disconnect(sid),
            "MENU_DISCONNECT_ALL" => {
                for id in ids {
                    self.disconnect(id);
                }
            }
            "MENU_RECONNECT" => {
                if self.sessions.get(sid).is_some_and(|s| s.connected) {
                    return Err("MENU_RECONNECT: sessionen är redan ansluten".into());
                }
                self.reconnect(sid)?;
            }
            "MENU_RECONNECT_ALL" => {
                let down: Vec<SessionId> = ids.into_iter().filter(|id| !self.sessions.get(*id).is_some_and(|s| s.connected)).collect();
                for id in down {
                    let _ = self.reconnect(id);
                }
            }
            "MENU_TAB_CLONE" | "SSH_NEW_SESSION" | "MENU_TAB_CLONE_IN_NEW_WINDOW" => {
                let t = self.terminals.get(&sid).ok_or("Fliken finns inte")?;
                let (title, settings, password, connection) = (t.title.clone(), t.settings.clone(), t.password.clone(), t.connection);
                let new = self.start(title, settings, password, connection)?.ok_or("Ingen flik öppnades")?;
                if action == "MENU_TAB_CLONE_IN_NEW_WINDOW" {
                    self.open_session_window(new);
                }
            }
            "MENU_TAB_SEND_TO_NEW_WINDOW" => self.open_session_window(sid),
            "MENU_TAB_CLOSE" | "MENU_CLOSE_WINDOW" | "SSH_CLOSE_SESSION" => {
                self.close_session(sid);
                let _ = self.app.emit("session-closed", sid);
            }
            "MENU_TAB_CLOSE_ALL" => {
                for id in ids {
                    self.close_session(id);
                    let _ = self.app.emit("session-closed", id);
                }
            }
            "MENU_TAB_NEXT" | "SSH_NEXT_SESSION" if !ids.is_empty() => activate(self, ids[(pos + 1) % ids.len()]),
            "MENU_TAB_PREV" | "SSH_PREV_SESSION" if !ids.is_empty() => activate(self, ids[(pos + ids.len() - 1) % ids.len()]),
            "MENU_TAB_N" => {
                let i: usize = name.trim().to_ascii_uppercase()[9..].parse().unwrap_or(1);
                let id = *ids.get(i - 1).ok_or_else(|| format!("{name}: flik {i} finns inte"))?;
                activate(self, id);
            }
            "MENU_TAB_NEW_SFTP" => {
                self.connect_sftp_tab(sid)?;
            }
            "MENU_LOG_SESSION" => {
                let t = self.terminals.get(&sid).ok_or("Fliken finns inte")?;
                if t.log_path.is_some() {
                    self.set_logging(sid, None, false)?;
                } else {
                    let template = t.ext.log_template.clone().or_else(|| t.settings.terminal.log_file.clone()).filter(|p| !p.is_empty()).unwrap_or_else(|| self.default_log_path(sid));
                    let ts = t.settings.terminal.log_timestamps;
                    self.set_logging(sid, Some(template), ts)?;
                }
            }
            "MENU_DEBUG_LOG" => {
                // Allt som tas emot, även escape-sekvenser, skrivs till loggen (rålogg).
                let t = self.terminals.get_mut(&sid).ok_or("Fliken finns inte")?;
                t.settings.terminal.log_raw = !t.settings.terminal.log_raw;
                let raw = t.settings.terminal.log_raw;
                self.set_status(if raw { "Rålogg på (gäller när loggen startas)" } else { "Rålogg av" });
            }
            "MENU_SCRIPT_CANCEL" => self.script_stop(None),
            "MENU_SCRIPT_START_RECORDING" => self.record_start(sid)?,
            "MENU_SCRIPT_STOP_RECORDING" => {
                let path = self.data_dir.join("scripts").join(format!("inspelning-{}.py", chrono::Local::now().format("%Y%m%d-%H%M%S")));
                self.record_stop(sid, Some(path.display().to_string()))?;
            }
            "MENU_SCRIPT_CANCEL_RECORDING" => {
                self.record_stop(sid, None)?;
            }
            "MENU_SAVE_SETTINGS_NOW" => self.persist(),
            "MENU_EXIT" => self.app.exit(0),
            "MENU_RECEIVE_KERMIT" | "MENU_RECEIVE_YMODEM" => {
                let proto = if action == "MENU_RECEIVE_KERMIT" { "kermit" } else { "ymodem" };
                self.xfer_start(sid, proto, false, Vec::new(), None, None)?;
            }
            "MENU_TOGGLE_SEND_COMMANDS_TO_ALL_SESSIONS" | "MENU_TOGGLE_COMMAND_WINDOW" => {
                let c = &mut self.extras.command_window;
                if action == "MENU_TOGGLE_COMMAND_WINDOW" {
                    c.visible = !c.visible;
                } else {
                    c.send_to_all_sessions = !c.send_to_all_sessions;
                }
                let _ = self.app.emit("command-window", self.extras.command_window.clone());
            }
            "MENU_PRINT_SCREEN" => {
                // Samma väg som Screen.Print (ett fel som kommer direkt rapporteras).
                let (tx, rx) = channel();
                self.script_ext(Some(sid), n::SCREEN_PRINT, Vec::new(), tx);
                if let Ok(Err(e)) = rx.try_recv() {
                    return Err(e);
                }
            }
            // I bakgrundsläget rörs fönstret inte.
            "MENU_TOGGLE_ALWAYS_ON_TOP" if !crate::background_window() => {
                let app = self.app.clone();
                let _ = std::thread::spawn(move || {
                    if let Some(w) = app.get_webview_window("main") {
                        let top = w.is_always_on_top().unwrap_or(false);
                        let _ = w.set_always_on_top(!top);
                    }
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// `Tab.ConnectSftp` / `MENU_TAB_NEW_SFTP`: SFTP-flik med fliken `sid`:s inställningar.
    fn connect_sftp_tab(&mut self, sid: SessionId) -> Result<SessionId, String> {
        let t = self.terminals.get(&sid).ok_or("Fliken finns inte")?;
        if !matches!(t.protocol, Protocol::Ssh | Protocol::OpenSsh) {
            return Err("ConnectSftp kräver en SSH2-session".into());
        }
        let (title, settings, password, connection) = (t.title.clone(), t.settings.clone(), t.password.clone(), t.connection);
        self.start_sftp(format!("{title} (SFTP)"), settings, password, connection)?.ok_or_else(|| "SFTP-fliken öppnades inte".into())
    }

    /// SFTP-flikarna som skriptflikar (efter terminalerna i `refresh_host`).
    pub fn sftp_script_tabs(&self) -> Vec<TabInfo> {
        let mut ids: Vec<SessionId> = self.extras.sftp.tabs.keys().copied().collect();
        ids.sort();
        ids.into_iter()
            .filter_map(|id| {
                let t = self.extras.sftp.tabs.get(&id)?;
                let c = self.extras.script_more.consoles.get(&id);
                let screen = c.map(|c| c.screen.join("\n")).unwrap_or_default();
                let lines = c.map_or(1, |c| c.screen.len().max(1));
                let col = c.and_then(|c| c.screen.last()).map_or(0, |l| l.chars().count());
                Some(TabInfo {
                    sid: id,
                    caption: t.title.clone(),
                    connected: self.sftp_connected(id) && !t.closed,
                    closed: t.closed,
                    screen,
                    rows: SFTP_ROWS,
                    cols: 80,
                    cursor: (lines, col + 1),
                })
            })
            .collect()
    }

    /// Skriver ut text på SFTP-flikens kommandorad (och till skripten).
    fn sftp_console_print(&mut self, id: SessionId, text: &str) {
        if let Some(c) = self.extras.script_more.consoles.get_mut(&id) {
            let mut first = true;
            for part in text.split('\n') {
                let part = part.trim_end_matches('\r');
                if first {
                    match c.screen.last_mut() {
                        Some(l) => l.push_str(part),
                        None => c.screen.push(part.to_string()),
                    }
                    first = false;
                } else {
                    c.screen.push(part.to_string());
                }
            }
            let extra = c.screen.len().saturating_sub(SFTP_ROWS);
            c.screen.drain(..extra);
        }
        self.scripts_feed(id, text.as_bytes());
    }

    /// Lägger utdata i kön (skrivs ut av `script_more_pump`).
    fn sftp_console_queue(&self, id: SessionId, text: String) {
        let _ = self.extras.script_more.tx.send((id, text, None));
    }

    /// Indata från ett skript (`Screen.Send`) till SFTP-flikens kommandorad.
    pub fn sftp_console_input(&mut self, id: SessionId, data: &[u8]) {
        if !self.extras.script_more.consoles.contains_key(&id) {
            self.sftp_console_open(id);
        }
        let text = String::from_utf8_lossy(data).into_owned();
        let mut echo = String::new();
        let mut lines = Vec::new();
        if let Some(c) = self.extras.script_more.consoles.get_mut(&id) {
            for ch in text.chars() {
                match ch {
                    '\r' | '\n' => {
                        if ch == '\n' && echo.ends_with("\r\n") && c.line.is_empty() {
                            continue;
                        }
                        echo.push_str("\r\n");
                        lines.push(std::mem::take(&mut c.line));
                    }
                    '\x08' | '\x7f' => {
                        c.line.pop();
                    }
                    ch => {
                        c.line.push(ch);
                        echo.push(ch);
                    }
                }
            }
        }
        self.sftp_console_queue(id, echo);
        for line in lines {
            self.sftp_console_run(id, line);
        }
    }

    fn sftp_console_open(&mut self, id: SessionId) {
        let cwd = self.extras.sftp.tabs.get(&id).map(|t| t.path.clone()).filter(|p| !p.is_empty()).unwrap_or_else(|| "/".into());
        // Den första prompten syns på skärmen men skickas inte till skripten: varje kommando
        // avslutas med en ny `sftp> `, så `Send` följt av `WaitForString("sftp>")` fungerar alltid.
        self.extras.script_more.consoles.insert(id, SftpConsole { line: String::new(), cwd, local: crate::prefs::download_dir(), screen: vec![SFTP_PROMPT.to_string()] });
    }

    fn sftp_console_run(&mut self, id: SessionId, line: String) {
        let w = words(&line);
        let cmd = w.first().map(|c| c.to_ascii_lowercase()).unwrap_or_default();
        let Some(c) = self.extras.script_more.consoles.get_mut(&id) else { return };
        match cmd.as_str() {
            "" => {
                self.sftp_console_queue(id, SFTP_PROMPT.into());
                return;
            }
            "lcd" => {
                let p = c.local.join(w.get(1).cloned().unwrap_or_default());
                let out = if p.is_dir() {
                    c.local = p.canonicalize().unwrap_or(p);
                    String::new()
                } else {
                    format!("lcd: {} finns inte\r\n", p.display())
                };
                self.sftp_console_queue(id, format!("{out}{SFTP_PROMPT}"));
                return;
            }
            "exit" | "quit" | "bye" => {
                self.close_session(id);
                let _ = self.app.emit("session-closed", id);
                return;
            }
            _ => {}
        }
        let Some(client) = self.sftp_script_client(id) else {
            self.sftp_console_queue(id, format!("SFTP är inte anslutet\r\n{SFTP_PROMPT}"));
            return;
        };
        let Some(c) = self.extras.script_more.consoles.get(&id) else { return };
        let (cwd, local, tx) = (c.cwd.clone(), c.local.clone(), self.extras.script_more.tx.clone());
        self.runtime.spawn(async move {
            let (out, new_cwd) = sftp_command(client, cwd, local, line).await;
            let text = if out.is_empty() { SFTP_PROMPT.to_string() } else { format!("{out}\r\n{SFTP_PROMPT}") };
            let _ = tx.send((id, text, new_cwd));
        });
    }

    /// Tar emot resultaten från SFTP-kommandona (anropas från skriptpumpen).
    pub fn script_more_pump(&mut self) {
        let done: Vec<_> = self.extras.script_more.rx.try_iter().collect();
        for (id, text, cwd) in done {
            let finished = text.ends_with(SFTP_PROMPT);
            if let (Some(c), Some(p)) = (self.extras.script_more.consoles.get_mut(&id), cwd) {
                c.cwd = p;
            }
            self.sftp_console_print(id, &text);
            // Flikens fillista visar ändringen.
            if finished && let Some(path) = self.extras.sftp.tabs.get(&id).map(|t| t.path.clone()).filter(|p| !p.is_empty()) {
                let _ = self.sftp_navigate(id, path);
            }
        }
        self.extras.script_more.consoles.retain(|id, _| self.extras.sftp.tabs.contains_key(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_special_name_is_known() {
        for n in SPECIAL_NAMES {
            assert!(special(n).is_some(), "{n} saknas");
        }
        // Hjälpens tabell bryter långa namn över två rader.
        assert_eq!(special("MENU_CLEAR_SCREEN_AND_\nSCROLLBACK"), Some(Special::Local(b"\x1b[2J\x1b[3J\x1b[H")));
        assert_eq!(special("vt_pf1"), Some(Special::Remote(b"\x1bOP")));
        assert_eq!(special("TN_ARE_YOU_THERE"), Some(Special::Command(SpecialCommand::Telnet(246))));
        assert_eq!(special("MENU_SEND_BREAK"), Some(Special::Command(SpecialCommand::Break)));
        assert_eq!(special("MENU_TAB_10"), Some(Special::App("MENU_TAB_N")));
        assert_eq!(special("MENU_TAB_11"), None);
        assert_eq!(special("VT_F20"), Some(Special::Remote(b"\x1b[34~")));
        assert!(matches!(special("MENU_THEMES_AQUA"), Some(Special::Unsupported(_))));
        assert_eq!(special("FINNS_INTE"), None);
        // Alla App-namn har en åtgärd i special_action (namnen är statiska kopior).
        for n in SPECIAL_NAMES {
            if let Some(Special::App(a)) = special(n) {
                assert!(a == "MENU_TAB_N" || SPECIAL_NAMES.contains(&a), "{n}");
            }
        }
    }

    #[test]
    fn sftp_command_line_helpers() {
        assert_eq!(remote_path("/home/u", "a/../b/./c"), "/home/u/b/c");
        assert_eq!(remote_path("/home/u", "/tmp/x"), "/tmp/x");
        assert_eq!(remote_path("/home/u", ".."), "/home");
        assert_eq!(remote_path("/", ".."), "/");
        assert_eq!(words(r#"put "C:\a b.txt" ny.txt"#), vec!["put", "C:\\a b.txt", "ny.txt"]);
        assert_eq!(words("  ls   "), vec!["ls"]);
        assert_eq!(file_name("/x/y/z.txt"), "z.txt");
    }

    #[test]
    fn global_option_booleans() {
        assert!(bool_val("1").unwrap() && bool_val("True").unwrap() && bool_val("-1").unwrap());
        assert!(!bool_val("0").unwrap() && !bool_val("False").unwrap());
        assert!(bool_val("kanske").is_err());
    }
}
