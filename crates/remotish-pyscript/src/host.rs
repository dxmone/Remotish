//! Gränssnittet mellan skriptmotorn och applikationen (värden).
//!
//! Alla flikindex i Rust-API:t är **0-baserade**. Skripten ser crt-skript-API:ts
//! 1-baserade index (`crt.GetTab(1)`, `Tab.Index`) – översättningen sker i
//! skriptlagret.

use std::path::{Path, PathBuf};

/// Konstanter som `crt.Dialog.MessageBox` använder (samma värden som
/// Win32 `MessageBox` och crt-skript-API:t).
pub mod consts {
    pub const BUTTON_OK: u32 = 0;
    pub const BUTTON_CANCEL: u32 = 1;
    pub const BUTTON_ABORTRETRYIGNORE: u32 = 2;
    pub const BUTTON_YESNOCANCEL: u32 = 3;
    pub const BUTTON_YESNO: u32 = 4;
    pub const BUTTON_RETRYCANCEL: u32 = 5;
    pub const ICON_STOP: u32 = 16;
    pub const ICON_QUESTION: u32 = 32;
    pub const ICON_WARN: u32 = 48;
    pub const ICON_INFO: u32 = 64;
    pub const DEFBUTTON1: u32 = 0;
    pub const DEFBUTTON2: u32 = 256;
    pub const DEFBUTTON3: u32 = 512;
    pub const IDOK: i32 = 1;
    pub const IDCANCEL: i32 = 2;
    pub const IDABORT: i32 = 3;
    pub const IDRETRY: i32 = 4;
    pub const IDIGNORE: i32 = 5;
    pub const IDYES: i32 = 6;
    pub const IDNO: i32 = 7;
}

/// Var en anslutning ska öppnas (`Session.Connect` resp. `ConnectInTab`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectTarget {
    /// `Session.Connect` på angiven flik: värden bör återanvända fliken om
    /// den är frånkopplad, annars öppna en ny flik.
    Tab(usize),
    /// `Session.ConnectInTab`: alltid en ny flik.
    NewTab,
}

/// Implementeras av applikationen (och av fejkvärdar i tester).
///
/// Alla metoder anropas från **skripttråden**, aldrig från UI-tråden. En
/// implementation måste därför vara trådsäker och får gärna blockera (t.ex.
/// i `message_box` medan användaren svarar) – det blockerar bara skriptet.
/// Metoderna får dock **inte** vänta på att skriptet självt ska göra något,
/// och de får anropa [`crate::ScriptFeeder::feed`] (som aldrig anropar
/// värden tillbaka).
pub trait ScriptHost: Send + Sync {
    /// Skicka data till fjärrsystemet på fliken.
    fn send(&self, tab: usize, data: &[u8]);
    /// Antal flikar.
    fn tab_count(&self) -> usize;
    /// Den aktiva fliken i UI:t.
    fn active_tab(&self) -> usize;
    /// Aktivera (visa) en flik.
    fn activate_tab(&self, _tab: usize) {}
    /// Flikens rubrik.
    fn tab_caption(&self, tab: usize) -> String;
    /// Är fliken ansluten?
    fn connected(&self, tab: usize) -> bool;
    /// Synlig skärmtext, en rad per `\n` (utan avslutande radbrytning krävs).
    fn screen_text(&self, tab: usize) -> String;
    /// Antal rader på skärmen.
    fn screen_rows(&self, tab: usize) -> usize;
    /// Antal kolumner på skärmen.
    fn screen_cols(&self, tab: usize) -> usize;
    /// Markörens position, **1-baserad** `(rad, kolumn)` som i crt-skript-API:t.
    fn cursor(&self, tab: usize) -> (usize, usize);
    /// Markerad text (`Screen.Selection`).
    fn selection(&self, _tab: usize) -> String {
        String::new()
    }
    /// Skriv text enbart till skärmen (`Screen.Send(text, True)`).
    fn print_to_screen(&self, _tab: usize, _text: &str) {}
    /// `Screen.SendSpecial("MENU_…"/"VT_…"/"TN_…")`.
    fn send_special(&self, _tab: usize, name: &str) {
        self.log(&format!("SendSpecial({name}) stöds inte"));
    }
    /// Loggmeddelande från skriptet (även `print()` och stderr hamnar här).
    fn log(&self, msg: &str);
    /// `crt.Dialog.MessageBox`. Returnerar `ID*`-kod; standard är `IDOK`
    /// utan att blockera.
    fn message_box(&self, _msg: &str, _title: &str, _buttons: u32) -> i32 {
        consts::IDOK
    }
    /// `crt.Dialog.Prompt`. `None` betyder avbrutet (skriptet får `""`).
    /// Standard: returnera förvalt värde utan interaktion.
    fn prompt(&self, _msg: &str, _title: &str, default: &str, _password: bool) -> Option<String> {
        Some(default.to_owned())
    }
    /// `crt.Dialog.FileOpenDialog`. `None` = avbrutet.
    fn file_open_dialog(
        &self,
        _title: &str,
        _button: &str,
        _default: &str,
        _filter: &str,
    ) -> Option<String> {
        None
    }
    /// Sätt systemets urklipp.
    fn clipboard_set(&self, text: &str);
    /// Läs systemets urklipp.
    fn clipboard_get(&self) -> String {
        String::new()
    }
    /// Öppna en session (`"/S namn"`, `"/SSH2 /L user host"`, sessionsnamn …)
    /// och returnera fliken den hamnade i. Värden bör aktivera fliken.
    fn connect(&self, spec: &str, target: ConnectTarget) -> Result<usize, String>;
    /// Koppla ner fliken.
    fn disconnect(&self, _tab: usize) {}
    /// Fjärradress för `Session.RemoteAddress`.
    fn remote_address(&self, _tab: usize) -> String {
        String::new()
    }
    /// Loggfil enligt sessionens inställningar.
    fn log_file(&self, _tab: usize) -> Option<PathBuf> {
        None
    }
    /// `Session.LogFileName = ...`.
    fn set_log_file(&self, _tab: usize, _path: &str) {}
    /// Loggar fliken just nu?
    fn logging(&self, _tab: usize) -> bool {
        false
    }
    /// `Session.Log(start, append, raw)`.
    fn set_logging(&self, _tab: usize, _enabled: bool, _append: bool, _raw: bool) -> Result<(), String> {
        Err("loggning stöds inte".into())
    }
    /// `os.startfile(path)` från skript – öppna fil/mapp i systemet.
    /// Standard: gör ingenting (skript startar aldrig processer själva).
    fn open_path(&self, _path: &Path) {}
    /// `crt.Quit()` – applikationen ombeds avsluta.
    fn quit(&self) {}
    /// Övriga delar av crt-skript-API:ts objektmodell (`Session.Lock`, `Tab.Clone`, `crt.FileTransfer`,
    /// `crt.CommandWindow`, `SessionConfiguration` …) som ett namn med argument, se
    /// [`ext_names`]. Listvärden i argumenten är kodade med [`ExtValue::encode_list`].
    /// Standard: stöds inte.
    fn ext(&self, _tab: usize, name: &str, _args: &[String]) -> Result<ExtValue, String> {
        Err(format!("{name} stöds inte av värden"))
    }
}

/// Namnen som skriptlagret skickar till [`ScriptHost::ext`] (samma i Python och VBScript).
pub mod ext_names {
    pub const SCREEN_PRINT: &str = "Screen.Print";
    /// `Screen.SendSpecial(namn)`; ett fel (okänt namn, fel protokoll) blir ett skriptfel. Värdar
    /// utan `ext` får [`ScriptHost::send_special`](super::ScriptHost::send_special) i stället.
    pub const SCREEN_SEND_SPECIAL: &str = "Screen.SendSpecial";
    pub const SESSION_SET_STATUS_TEXT: &str = "Session.SetStatusText";
    pub const SESSION_PATH: &str = "Session.Path";
    pub const SESSION_LABEL: &str = "Session.Label";
    pub const SESSION_REMOTE_PORT: &str = "Session.RemotePort";
    pub const SESSION_LOCAL_ADDRESS: &str = "Session.LocalAddress";
    pub const SESSION_LOCK: &str = "Session.Lock";
    pub const SESSION_UNLOCK: &str = "Session.Unlock";
    pub const SESSION_LOCKED: &str = "Session.Locked";
    pub const SESSION_PRINT: &str = "Session.Print";
    pub const TAB_CLOSE: &str = "Tab.Close";
    pub const TAB_CLONE: &str = "Tab.Clone";
    pub const TAB_CONNECT_SFTP: &str = "Tab.ConnectSftp";
    pub const TAB_SET_CAPTION: &str = "Tab.SetCaption";
    pub const TAB_RESET_CAPTION: &str = "Tab.ResetCaption";
    pub const DIALOG_FILE_SAVE: &str = "Dialog.FileSaveDialog";
    pub const COMMAND_WINDOW_GET: &str = "CommandWindow.Get";
    pub const COMMAND_WINDOW_SET: &str = "CommandWindow.Set";
    pub const COMMAND_WINDOW_SEND: &str = "CommandWindow.Send";
    pub const FILE_TRANSFER: &str = "FileTransfer";
    pub const CONFIG_GET: &str = "Config.Get";
    pub const CONFIG_SAVE: &str = "Config.Save";
    pub const CONFIG_CONNECT: &str = "Config.Connect";
    pub const ACTIVE_PRINTER: &str = "crt.ActivePrinter";
    /// `crt.Window`: `Get(Caption|State|Active)`, `SetCaption(text)`, `Show(state)`, `Activate`.
    pub const WINDOW_GET: &str = "Window.Get";
    pub const WINDOW_SET_CAPTION: &str = "Window.SetCaption";
    pub const WINDOW_SHOW: &str = "Window.Show";
    pub const WINDOW_ACTIVATE: &str = "Window.Activate";
    /// `crt.Config` (GlobalConfiguration): `Get(namn)`, `Set(namn, värde)` och `Save`.
    pub const GLOBAL_CONFIG_GET: &str = "GlobalConfig.Get";
    pub const GLOBAL_CONFIG_SET: &str = "GlobalConfig.Set";
    pub const GLOBAL_CONFIG_SAVE: &str = "GlobalConfig.Save";
    /// Sökvägen till appens värdnyckeldatabas (VRALib `GlobalConfig.HostKeyDatabase`).
    pub const HOST_KEY_DATABASE: &str = "GlobalConfig.HostKeyDatabase";
}

/// Värde från [`ScriptHost::ext`].
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ExtValue {
    #[default]
    None,
    Bool(bool),
    Int(i64),
    Str(String),
    /// Strängvektorer (`Z:`-alternativ i sessionsinställningarna).
    List(Vec<String>),
}

impl ExtValue {
    /// Prefix för en lista som skickats som ett argument (elementen avgränsas med NUL).
    pub const LIST_PREFIX: &'static str = "\u{1}L";

    /// Kodar en lista som ett strängargument till [`ScriptHost::ext`].
    pub fn encode_list(items: &[String]) -> String {
        format!("{}{}", Self::LIST_PREFIX, items.join("\0"))
    }

    /// Avkodar ett argument: en kodad lista eller en vanlig sträng.
    pub fn decode_arg(arg: &str) -> ExtValue {
        match arg.strip_prefix(Self::LIST_PREFIX) {
            Some("") => ExtValue::List(Vec::new()),
            Some(rest) => ExtValue::List(rest.split('\0').map(str::to_string).collect()),
            None => ExtValue::Str(arg.to_string()),
        }
    }

    /// Typkod och text för skriptlagret: 0 inget, 1 bool, 2 heltal, 3 sträng, 4 lista (NUL-avgränsad).
    pub fn to_wire(&self) -> (i64, String) {
        match self {
            ExtValue::None => (0, String::new()),
            ExtValue::Bool(b) => (1, if *b { "1".into() } else { "0".into() }),
            ExtValue::Int(i) => (2, i.to_string()),
            ExtValue::Str(s) => (3, s.clone()),
            ExtValue::List(l) => (4, l.join("\0")),
        }
    }
}
