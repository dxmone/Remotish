//! VRALib:s filobjekt mot OpenSSH (`REMOTISH_TEST_SSH`): IBinaryStream (filer och
//! `BinIn`/`BinOut`), FileInformation (`Stat`/`LStat`/`SetStat`), IFileObject/IFolderObject med
//! samlingar, IDriveObject, `CopyFile`/`CopyFolder`, `HashFile`, ContentEncoding och
//! `ReadUntil`:s utparameter MatchIndex – i Python, VBScript och JScript.

mod common;

use common::{FakeHost, FakeTab, finish, temp_dir};
use remotish_pyscript::{ScriptOptions, ScriptRun};

fn ssh_env() -> Option<(String, u16, String, String)> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_SSH") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men REMOTISH_TEST_SSH är inte satt");
        return None;
    };
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    Some((p[0].into(), p[1].parse().unwrap(), p[2].into(), p[3].into()))
}

fn run(start: fn(ScriptOptions, std::sync::Arc<dyn remotish_pyscript::ScriptHost>) -> ScriptRun, src: &str, file: &str) -> Option<Vec<String>> {
    let (host, port, user, pw) = ssh_env()?;
    let dir = temp_dir("vralib-files");
    let h = FakeHost::new(vec![FakeTab::new("t1", true)]);
    let args = vec![format!("{host}:{port}"), user, pw, dir.join("kh").display().to_string()];
    let r = h.run_with(start, ScriptOptions { source: src.into(), path: file.into(), args, ..Default::default() });
    finish(&r).unwrap_or_else(|e| panic!("{file}: {e}\n{:#?}", h.messages()));
    Some(h.messages())
}

const PY: &str = r#"import win32com.client, datetime
D = win32com.client.Dispatch
a = [crt.Arguments.GetArg(i) for i in range(4)]
def say(*x):
    crt.Dialog.MessageBox(" ".join(str(v) for v in x))
c = D("VRALib.Connection")
c.HostKeyDatabasePath = a[3]
c.AutoAcceptHostKey = True
c.Username = a[1]
c.Password = a[2]
c.Connect(a[0])
fs = c.FileSystemObject
tmp = fs.GetTempFolder(True)
fs.ChangeDirectory(tmp)
b = fs.CreateBinaryFile("b.bin")
b.Write(bytes([0, 1, 2, 255]))
b.Close()
r = fs.OpenBinaryFile("b.bin")
say(list(r.Read(2)), r.Position, list(r.ReadAll()), r.AtEndOfStream)
w = fs.OpenBinaryFile("b.bin", 3)
w.Position = 1
w.Write(bytes([9]))
w.Close()
say(list(fs.OpenBinaryFile("b.bin").ReadAll()))
st = fs.Stat("b.bin")
say(st.Size, st.SizePresent, st.Type, st.PermissionPresent, st.CreateTimePresent)
try:
    st.CreateTime
except ScriptError:
    say("CreateTime saknas")
fi = D("VRALib.FileInformation")
fi.Permissions = 384
fi.ModifyTime = datetime.datetime(2020, 1, 2, 3, 4, 5)
fs.SetStat("b.bin", fi)
st = fs.LStat("b.bin")
say(st.Permissions, st.ModifyTime == datetime.datetime(2020, 1, 2, 3, 4, 5))
fs.CreateFolder("d")
fs.CopyFile("b.bin", "d")
fs.CopyFolder("d", "e")
say(fs.FileExists("e/b.bin"), fs.HashFile("e/b.bin", "sha256,md5"))
f = fs.GetFile("e/b.bin")
say(f.Name, f.Size, f.Attributes & 32, f.ParentFolder.Name, f.DateLastModified.year >= 2024)
fo = fs.GetFolder(tmp)
say(fo.Files.Count, fo.SubFolders.Count, fo.SubFolders.Item(0).Name, fo.Files.Item(0).Name, fo.Size)
dr = fs.GetDrive(tmp)
say(dr.TotalSize > 0, dr.AvailableSpace > 0, dr.IsReady, dr.RootFolder.Path == tmp, len(fs.Drives))
t = fs.CreateTextFile("u16.txt", True, -1)
t.WriteLine("Åsa")
t.Close()
raw = fs.OpenBinaryFile("u16.txt").ReadAll()
say(list(raw[:2]), fs.OpenTextFile("u16.txt").ReadAll().strip(), fs.GetFile("u16.txt").OpenAsTextStream(1, -1).ReadLine())
t = fs.OpenTextFile("ansi.txt", 2, True, -2)
t.Write("Åsa")
t.Close()
say(list(fs.OpenBinaryFile("ansi.txt").ReadAll()), fs.OpenTextFile("ansi.txt", 1, False, -2).ReadAll(), fs.OpenTextFile("ansi.txt", 1, False, 0).ReadAll())
x = c.CreateExec()
x.UsePty = False
x.Command = "printf '\\001\\002'"
x.Begin()
say(list(x.BinOut.ReadAll()))
x = c.CreateExec()
x.UsePty = False
x.Command = "od -An -tu1"
x.Begin(False)
x.BinIn.Write(bytes([65, 66]))
x.BinIn.Close()
x.Wait()
say(x.StdOut.ReadAll().split())
sh = c.Shell(False)
sh.StdIn.WriteLine("echo start SLUT")
o = sh.StdOut
o.ReadTimeOut = 15000
say(o.ReadUntil(["NEJ", "SLUT"], 0), o.ReadUntil(["\n"]) == "")
sh.StdIn.WriteLine("exit")
sh.Wait()
fs.DeleteFolder(tmp, True)
c.Disconnect()
"#;

#[test]
fn vralib_files_python() {
    let Some(m) = run(ScriptRun::start_with, PY, "files.py") else { return };
    let expect = [
        "[0, 1] 2 [2, 255] True",
        "[0, 9, 2, 255]",
        "4 True 1 True False",
        "CreateTime saknas",
        "384 True",
        "True cbc1474721f6962df36cb3bccf1f57247b0837bd2e587891d9caa0430089d5f7",
        "b.bin 4 32 e True",
        "1 2 d b.bin 12",
        "True True True True 1",
        "[255, 254] Åsa Åsa",
        "[197, 115, 97] Åsa ?sa",
        "[1, 2]",
        "['65', '66']",
        "('start ', 1) True",
    ];
    assert_eq!(m, expect);
}

const VBS: &str = r#"Sub Main
  Set c = CreateObject("VRALib.Connection")
  c.HostKeyDatabasePath = crt.Arguments(3)
  c.AutoAcceptHostKey = True
  c.Username = crt.Arguments(1)
  c.Password = crt.Arguments(2)
  c.Connect crt.Arguments(0)
  Set fs = c.FileSystemObject
  tmp = fs.GetTempFolder(True)
  fs.ChangeDirectory tmp
  Set t = fs.CreateTextFile("a.txt")
  t.Write "ABC"
  t.Close
  b = fs.OpenBinaryFile("a.txt").ReadAll
  crt.Dialog.MessageBox LenB(b) & " " & AscB(MidB(b, 2, 1))
  Set w = fs.CreateBinaryFile("kopia.bin", True)
  w.Write b
  w.Close
  crt.Dialog.MessageBox fs.HashFile("kopia.bin", "md5")
  Set st = fs.Stat("a.txt")
  crt.Dialog.MessageBox TypeName(st.ModifyTime) & " " & (Year(st.ModifyTime) >= 2024)
  Set fi = CreateObject("VRALib.FileInformation")
  fi.ModifyTime = DateSerial(2021, 6, 7) + TimeSerial(8, 9, 10)
  fs.SetStat "a.txt", fi
  crt.Dialog.MessageBox fs.GetFile("a.txt").DateLastModified = DateSerial(2021, 6, 7) + TimeSerial(8, 9, 10)
  Set sh = c.Shell(False)
  sh.StdIn.WriteLine "echo start SLUT"
  Set o = sh.StdOut
  o.ReadTimeOut = 15000
  idx = -5
  s = o.ReadUntil(Array("NEJ", "SLUT"), idx)
  crt.Dialog.MessageBox "[" & s & "] " & idx
  sh.StdIn.WriteLine "exit"
  sh.Wait
  fs.DeleteFolder tmp, True
  c.Disconnect
End Sub
"#;

#[cfg(windows)]
#[test]
fn vralib_files_vbscript() {
    if !common::vbscript_or_skip() {
        return;
    }
    let Some(m) = run(ScriptRun::start_vbscript, VBS, "files.vbs") else { return };
    assert_eq!(m, ["3 66", "902fbdd2b1df0c4f70b4a5d23525e932", "Date True", "True", "[start ] 1"]);
}

const JS: &str = r#"function main() {
  var c = new ActiveXObject("VRALib.Connection");
  c.HostKeyDatabasePath = crt.Arguments.GetArg(3);
  c.AutoAcceptHostKey = true;
  c.Username = crt.Arguments.GetArg(1);
  c.Password = crt.Arguments.GetArg(2);
  c.Connect(crt.Arguments.GetArg(0));
  var fs = c.FileSystemObject;
  var tmp = fs.GetTempFolder(true);
  fs.ChangeDirectory(tmp);
  var w = fs.CreateBinaryFile("j.bin");
  w.Write([104, 105]);
  w.Close();
  var arr = new VBArray(fs.OpenBinaryFile("j.bin").ReadAll()).toArray();
  crt.Dialog.MessageBox(arr.join(",") + " " + fs.OpenTextFile("j.bin").ReadAll());
  var d = new Date(fs.GetFile("j.bin").DateLastModified);
  crt.Dialog.MessageBox(d.getFullYear() >= 2024 ? "datum" : "fel");
  var x = c.CreateExec();
  x.UsePty = false;
  x.Command = "echo NEJ";
  x.Begin();
  crt.Dialog.MessageBox("[" + x.StdOut.ReadUntil(["NEJ", "SLUT"], 0) + "]");
  fs.DeleteFolder(tmp, true);
  c.Disconnect();
}
"#;

#[cfg(windows)]
#[test]
fn vralib_files_jscript() {
    if !remotish_pyscript::jscript_available() {
        return;
    }
    let Some(m) = run(ScriptRun::start_jscript, JS, "files.js") else { return };
    assert_eq!(m, ["104,105 hi", "datum", "[]"]);
}
