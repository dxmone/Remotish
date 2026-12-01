//! Resten av crt-skript-API:ts objektmodell ("Script Objects Reference"):
//! `crt.FileTransfer`, `crt.CommandWindow`, `crt.OpenSessionConfiguration`/`SessionConfiguration`,
//! `crt.ActivePrinter`, `Screen.Print`, Session-egenskaperna (`Config`, `Label`, `LocalAddress`,
//! `Lock`/`Unlock`/`Locked`, `Path`, `RemotePort`, `SetStatusText`, `Print`), Tab-metoderna
//! (`Clone`, `Close`, `ConnectSftp`, `ResetCaption`, `Caption =`), `Dialog.FileSaveDialog` och
//! `Clipboard`-konstanterna – i Python och VBScript mot samma fejkvärd.

mod common;

use common::{FakeHost, FakeTab, finish};

fn calls(host: &FakeHost) -> Vec<(usize, String, Vec<String>)> {
    host.rec.lock().unwrap().ext_calls.clone()
}

fn names(host: &FakeHost) -> Vec<String> {
    calls(host).into_iter().map(|(_, n, a)| if a.is_empty() { n } else { format!("{n}({})", a.join("|")) }).collect()
}

const PY: &str = r#"
t = crt.GetTab(2)
crt.Dialog.MessageBox("port=%d låst=%s sökväg=%s" % (t.Session.RemotePort, t.Session.Locked, t.Session.Path))
t.Session.Lock("hemligt")
t.Session.Unlock("hemligt")
t.Session.SetStatusText("Klart")
t.Session.Print()
t.Screen.Print()
t.Caption = "Ny rubrik"
t.ResetCaption()
c = t.Clone()
crt.Dialog.MessageBox("klon=%d" % c.Index)
s = t.ConnectSftp()
t.Close()
crt.Dialog.MessageBox(crt.Dialog.FileSaveDialog("Spara", "Text (*.txt)|*.txt||", "logg.txt"))
crt.CommandWindow.Text = "show version"
crt.CommandWindow.SendToAllSessions = True
crt.Dialog.MessageBox(crt.CommandWindow.Text)
crt.CommandWindow.Send()
ft = crt.FileTransfer
crt.Dialog.MessageBox(ft.DownloadFolder)
ft.DownloadFolder = "D:\\Ned"
ft.AddToUploadList("a.bin")
ft.ClearUploadList()
ft.SendXmodem("x.bin")
ft.ReceiveXmodem("y.bin")
ft.SendYmodem("z.bin")
ft.ReceiveYmodem()
ft.SendKermit("k.bin")
ft.ReceiveKermit()
cfg = crt.OpenSessionConfiguration("router1")
crt.Dialog.MessageBox("%s:%d %s" % (cfg.GetOption("Hostname"), cfg.GetOption("[SSH2] Port"), ",".join(cfg.GetOption("Port Forward Table V3"))))
cfg.SetOption("Hostname", "router2")
cfg.SetOption("Port Forward Table V3", ["x", "y"])
crt.Dialog.MessageBox(cfg.GetOption("Hostname"))
cfg.Save()
tab = cfg.ConnectInTab()
own = crt.GetActiveTab().Session.Config
own.SetOption("Emulation", "VT100")
own.Save()
crt.Dialog.MessageBox(crt.ActivePrinter + " " + crt.Clipboard.CF_UNICODETEXT)
try:
    crt.OpenSessionConfiguration("finns-inte")
    crt.Dialog.MessageBox("inget fel")
except ScriptError as e:
    crt.Dialog.MessageBox("fel: %s" % e)
"#;

const VBS: &str = "# $language = \"VBScript\"\r\n# $interface = \"1.0\"\r\n\
Sub Main\r\n\
  Set t = crt.GetTab(2)\r\n\
  crt.Dialog.MessageBox \"port=\" & t.Session.RemotePort & \" låst=\" & t.Session.Locked & \" sökväg=\" & t.Session.Path\r\n\
  t.Session.Lock \"hemligt\"\r\n\
  t.Session.Unlock \"hemligt\"\r\n\
  t.Session.SetStatusText \"Klart\"\r\n\
  t.Session.Print\r\n\
  t.Screen.Print\r\n\
  t.Caption = \"Ny rubrik\"\r\n\
  t.ResetCaption\r\n\
  Set c = t.Clone\r\n\
  crt.Dialog.MessageBox \"klon=\" & c.Index\r\n\
  Set s = t.ConnectSftp\r\n\
  t.Close\r\n\
  crt.Dialog.MessageBox crt.Dialog.FileSaveDialog(\"Spara\", \"Text (*.txt)|*.txt||\", \"logg.txt\")\r\n\
  crt.CommandWindow.Text = \"show version\"\r\n\
  crt.CommandWindow.SendToAllSessions = True\r\n\
  crt.Dialog.MessageBox crt.CommandWindow.Text\r\n\
  crt.CommandWindow.Send\r\n\
  Set ft = crt.FileTransfer\r\n\
  crt.Dialog.MessageBox ft.DownloadFolder\r\n\
  ft.DownloadFolder = \"D:\\Ned\"\r\n\
  ft.AddToUploadList \"a.bin\"\r\n\
  ft.ClearUploadList\r\n\
  ft.SendXmodem \"x.bin\"\r\n\
  ft.ReceiveXmodem \"y.bin\"\r\n\
  ft.SendYmodem \"z.bin\"\r\n\
  ft.ReceiveYmodem\r\n\
  ft.SendKermit \"k.bin\"\r\n\
  ft.ReceiveKermit\r\n\
  Set cfg = crt.OpenSessionConfiguration(\"router1\")\r\n\
  crt.Dialog.MessageBox cfg.GetOption(\"Hostname\") & \":\" & cfg.GetOption(\"[SSH2] Port\") & \" \" & Join(cfg.GetOption(\"Port Forward Table V3\"), \",\")\r\n\
  cfg.SetOption \"Hostname\", \"router2\"\r\n\
  cfg.SetOption \"Port Forward Table V3\", Array(\"x\", \"y\")\r\n\
  crt.Dialog.MessageBox cfg.GetOption(\"Hostname\")\r\n\
  cfg.Save\r\n\
  Set tab = cfg.ConnectInTab\r\n\
  Set own = crt.GetActiveTab().Session.Config\r\n\
  own.SetOption \"Emulation\", \"VT100\"\r\n\
  own.Save\r\n\
  crt.Dialog.MessageBox crt.ActivePrinter & \" \" & crt.Clipboard.CF_UNICODETEXT\r\n\
  On Error Resume Next\r\n\
  Set bad = crt.OpenSessionConfiguration(\"finns-inte\")\r\n\
  If Err.Number <> 0 Then crt.Dialog.MessageBox \"fel: \" & Err.Description Else crt.Dialog.MessageBox \"inget fel\"\r\n\
End Sub\r\n";

fn check(host: &FakeHost) {
    let m = host.messages();
    assert_eq!(m[0], "port=2222 låst=True sökväg=Nät/router1");
    assert_eq!(m[1], "klon=3");
    assert_eq!(m[2], "");
    assert_eq!(m[3], "cw:Text");
    assert_eq!(m[4], "C:\\Hämtat");
    assert_eq!(m[5], "router1:22 a,b");
    assert_eq!(m[6], "router2", "ändringen syns före Save");
    assert_eq!(m[7], "Microsoft Print to PDF CF_UNICODETEXT");
    assert!(m[8].starts_with("fel: ") && m[8].contains("Sessionen finns inte"), "{m:?}");
    let n = names(host);
    let expect = [
        "Session.Lock(hemligt|0)",
        "Session.Unlock(hemligt)",
        "Session.SetStatusText(Klart)",
        "Session.Print",
        "Screen.Print",
        "Tab.SetCaption(Ny rubrik)",
        "Tab.ResetCaption",
        "Tab.Clone",
        "Tab.ConnectSftp",
        "Tab.Close",
        "Dialog.FileSaveDialog(Spara|logg.txt|Text (*.txt)|*.txt||)",
        "CommandWindow.Set(Text|show version)",
        "CommandWindow.Set(SendToAllSessions|1)",
        "CommandWindow.Send",
        "FileTransfer(SetDownloadFolder|D:\\Ned)",
        "FileTransfer(AddToUploadList|a.bin)",
        "FileTransfer(ClearUploadList)",
        "FileTransfer(SendXmodem|x.bin)",
        "FileTransfer(ReceiveXmodem|y.bin)",
        "FileTransfer(SendYmodem|z.bin)",
        "FileTransfer(ReceiveYmodem)",
        "FileTransfer(SendKermit|k.bin)",
        "FileTransfer(ReceiveKermit)",
        "Config.Save(router1|Hostname|router2|Port Forward Table V3|\u{1}Lx\0y)",
        "Config.Connect(router1)",
        "Config.Save(|Emulation|VT100)",
        "crt.ActivePrinter",
    ];
    for e in expect {
        assert!(n.iter().any(|x| x == e), "saknar {e:?} i {n:#?}");
    }
    // Flikbundna anrop går till flik 2 (index 1).
    let c = calls(host);
    assert!(c.iter().filter(|(_, n, _)| n.starts_with("Session.") || n.starts_with("Tab.")).all(|(t, _, _)| *t == 1), "{c:?}");
}

fn host() -> std::sync::Arc<FakeHost> {
    FakeHost::new(vec![FakeTab::new("t1", true), FakeTab::new("t2", true), FakeTab::new("t3", true)])
}

#[test]
fn python_object_model_extensions() {
    let host = host();
    let run = host.run_source(PY);
    finish(&run).unwrap();
    check(&host);
}

#[cfg(windows)]
#[test]
fn vbscript_object_model_extensions() {
    if !common::vbscript_or_skip() {
        return;
    }
    let host = host();
    let run = host.run_vbs(VBS);
    finish(&run).unwrap();
    check(&host);
}

/// Samma objektmodell i JScript (`# $language = "JScript"`).
const JS: &str = r#"# $language = "JScript"
# $interface = "1.0"
function main() {
  var t = crt.GetTab(2);
  crt.Dialog.MessageBox("port=" + t.Session.RemotePort + " låst=" + (t.Session.Locked ? "True" : "False") + " sökväg=" + t.Session.Path);
  t.Session.Lock("hemligt");
  t.Session.Unlock("hemligt");
  t.Session.SetStatusText("Klart");
  t.Session.Print();
  t.Screen.Print();
  t.Caption = "Ny rubrik";
  t.ResetCaption();
  var c = t.Clone();
  crt.Dialog.MessageBox("klon=" + c.Index);
  var s = t.ConnectSftp();
  t.Close();
  crt.Dialog.MessageBox(crt.Dialog.FileSaveDialog("Spara", "Text (*.txt)|*.txt||", "logg.txt"));
  crt.CommandWindow.Text = "show version";
  crt.CommandWindow.SendToAllSessions = true;
  crt.Dialog.MessageBox(crt.CommandWindow.Text);
  crt.CommandWindow.Send();
  var ft = crt.FileTransfer;
  crt.Dialog.MessageBox(ft.DownloadFolder);
  ft.DownloadFolder = "D:\\Ned";
  ft.AddToUploadList("a.bin");
  ft.ClearUploadList();
  ft.SendXmodem("x.bin");
  ft.ReceiveXmodem("y.bin");
  ft.SendYmodem("z.bin");
  ft.ReceiveYmodem();
  ft.SendKermit("k.bin");
  ft.ReceiveKermit();
  var cfg = crt.OpenSessionConfiguration("router1");
  crt.Dialog.MessageBox(cfg.GetOption("Hostname") + ":" + cfg.GetOption("[SSH2] Port") + " " + new VBArray(cfg.GetOption("Port Forward Table V3")).toArray().join(","));
  cfg.SetOption("Hostname", "router2");
  cfg.SetOption("Port Forward Table V3", ["x", "y"]);
  crt.Dialog.MessageBox(cfg.GetOption("Hostname"));
  cfg.Save();
  var tab = cfg.ConnectInTab();
  var own = crt.GetActiveTab().Session.Config;
  own.SetOption("Emulation", "VT100");
  own.Save();
  crt.Dialog.MessageBox(crt.ActivePrinter + " " + crt.Clipboard.CF_UNICODETEXT);
  try {
    crt.OpenSessionConfiguration("finns-inte");
    crt.Dialog.MessageBox("inget fel");
  } catch (e) {
    crt.Dialog.MessageBox("fel: " + e.message);
  }
}
"#;

#[cfg(windows)]
#[test]
fn jscript_object_model_extensions() {
    if !remotish_pyscript::jscript_available() {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "JScript-motorn saknas");
        return;
    }
    let host = host();
    let run = host.run_with(
        remotish_pyscript::ScriptRun::start_auto,
        remotish_pyscript::ScriptOptions { source: JS.into(), path: "test.js".into(), ..Default::default() },
    );
    finish(&run).unwrap();
    check(&host);
}

// --- crt.Window och crt.Config (GlobalConfiguration) -------------------------------------------

const WINDOW_PY: &str = r#"
w = crt.Window
crt.Dialog.MessageBox("%s|%d|%s" % (w.Caption, w.State, w.Active))
w.Caption = "Min rubrik"
w.Show(2)
w.Show(3)
w.Activate()
try:
    w.Show(7)
except ScriptError as e:
    crt.Dialog.MessageBox("fel läge")
g = crt.Config
crt.Dialog.MessageBox("%d %s" % (g.GetOption("Paste On Right Button"), g.Config.GetOption("Upload Directory V2")))
g.SetOption("Paste On Right Button", False)
g.Save()
try:
    g.GetOption("Finns Inte")
except ScriptError as e:
    crt.Dialog.MessageBox(str(e))
"#;

const WINDOW_VBS: &str = "Set w = crt.Window\r\n\
crt.Dialog.MessageBox w.Caption & \"|\" & w.State & \"|\" & w.Active\r\n\
w.Caption = \"Min rubrik\"\r\n\
w.Show 2\r\n\
w.Show 3\r\n\
w.Activate\r\n\
On Error Resume Next\r\n\
w.Show 7\r\n\
If Err.Number <> 0 Then crt.Dialog.MessageBox \"fel läge\"\r\n\
Err.Clear\r\n\
On Error GoTo 0\r\n\
Set g = crt.Config\r\n\
crt.Dialog.MessageBox g.GetOption(\"Paste On Right Button\") & \" \" & g.Config.GetOption(\"Upload Directory V2\")\r\n\
g.SetOption \"Paste On Right Button\", False\r\n\
g.Save\r\n\
On Error Resume Next\r\n\
x = g.GetOption(\"Finns Inte\")\r\n\
crt.Dialog.MessageBox Err.Description\r\n";

const WINDOW_JS: &str = r#"var w = crt.Window;
crt.Dialog.MessageBox(w.Caption + "|" + w.State + "|" + (w.Active ? "True" : "False"));
w.Caption = "Min rubrik";
w.Show(2);
w.Show(3);
w.Activate();
try { w.Show(7); } catch (e) { crt.Dialog.MessageBox("fel läge"); }
var g = crt.Config;
crt.Dialog.MessageBox(g.GetOption("Paste On Right Button") + " " + g.Config.GetOption("Upload Directory V2"));
g.SetOption("Paste On Right Button", false);
g.Save();
try { g.GetOption("Finns Inte"); } catch (e) { crt.Dialog.MessageBox(e.message); }
"#;

fn check_window(host: &FakeHost) {
    assert_eq!(
        host.messages(),
        vec!["Remotish fejk|3|False", "fel läge", "1 C:\\Upp", "Okänt globalt alternativ: Finns Inte"]
    );
    let n = names(host);
    for e in [
        "Window.Get(Caption)",
        "Window.Get(State)",
        "Window.Get(Active)",
        "Window.SetCaption(Min rubrik)",
        "Window.Show(2)",
        "Window.Show(3)",
        "Window.Activate",
        "GlobalConfig.Get(Paste On Right Button)",
        "GlobalConfig.Set(Paste On Right Button|0)",
        "GlobalConfig.Save",
    ] {
        assert!(n.iter().any(|x| x == e), "saknar {e:?} i {n:#?}");
    }
    assert!(!n.iter().any(|x| x == "Window.Show(7)"), "ogiltigt läge ska inte nå värden");
}

#[test]
fn python_window_and_global_config() {
    let host = host();
    finish(&host.run_source(WINDOW_PY)).unwrap();
    check_window(&host);
}

#[cfg(windows)]
#[test]
fn vbscript_window_and_global_config() {
    if !common::vbscript_or_skip() {
        return;
    }
    let host = host();
    finish(&host.run_vbs(WINDOW_VBS)).unwrap();
    check_window(&host);
}

#[cfg(windows)]
#[test]
fn jscript_window_and_global_config() {
    if !remotish_pyscript::jscript_available() {
        return;
    }
    let host = host();
    let run = host.run_with(
        remotish_pyscript::ScriptRun::start_jscript,
        remotish_pyscript::ScriptOptions { source: WINDOW_JS.into(), path: "w.js".into(), ..Default::default() },
    );
    finish(&run).unwrap();
    check_window(&host);
}

// --- crt.ActivePrinter = "namn" -------------------------------------------------------------

fn check_printer_set(host: &FakeHost) {
    let n = names(host);
    assert!(n.iter().any(|x| x == "crt.ActivePrinter(Microsoft Print to PDF)"), "{n:#?}");
    assert_eq!(host.messages(), vec!["Microsoft Print to PDF"]);
}

#[test]
fn python_active_printer_setter() {
    let host = host();
    finish(&host.run_source("crt.ActivePrinter = 'Microsoft Print to PDF'\ncrt.Dialog.MessageBox(crt.ActivePrinter)\n")).unwrap();
    check_printer_set(&host);
}

#[cfg(windows)]
#[test]
fn vbscript_active_printer_setter() {
    if !common::vbscript_or_skip() {
        return;
    }
    let host = host();
    finish(&host.run_vbs("crt.ActivePrinter = \"Microsoft Print to PDF\"\r\ncrt.Dialog.MessageBox crt.ActivePrinter\r\n")).unwrap();
    check_printer_set(&host);
}

#[cfg(windows)]
#[test]
fn jscript_active_printer_setter() {
    if !remotish_pyscript::jscript_available() {
        return;
    }
    let host = host();
    let run = host.run_with(
        remotish_pyscript::ScriptRun::start_jscript,
        remotish_pyscript::ScriptOptions { source: "crt.ActivePrinter = 'Microsoft Print to PDF';\ncrt.Dialog.MessageBox(crt.ActivePrinter);\n".into(), path: "p.js".into(), ..Default::default() },
    );
    finish(&run).unwrap();
    check_printer_set(&host);
}
