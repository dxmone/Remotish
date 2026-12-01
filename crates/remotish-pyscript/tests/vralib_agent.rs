//! `VRALib.Agent` (`AddKey(Filename, Passphrase)`) och Remotish-tilläggen
//! `Keys`, `RemoveKey` och `RemoveAllKeys` mot en egen SSH-agent på ett namngivet rör
//! (`SSH_AUTH_SOCK`), i Python, VBScript och JScript. `VRALib.License` ger ett fel med skälet.
//! Eget testprogram: testet sätter `SSH_AUTH_SOCK` för processen.
#![cfg(windows)]

mod common;

use common::{FakeHost, FakeTab, finish, temp_dir};
use remotish_pyscript::{ScriptOptions, ScriptRun};

const PY: &str = r#"import win32com.client
a = win32com.client.Dispatch("VRALib.Agent")
key, pw = crt.Arguments.GetArg(0), crt.Arguments.GetArg(1)
a.RemoveAllKeys()
try:
    a.AddKey(key, "fel")
except ScriptError:
    crt.Dialog.MessageBox("fel lösenfras")
a.AddKey(key, pw)
k = a.Keys()
crt.Dialog.MessageBox("%d %s" % (len(k), k[0]))
a.RemoveKey(key + ".pub")
crt.Dialog.MessageBox(str(len(a.Keys())))
try:
    win32com.client.Dispatch("VRALib.License")
except ScriptError as e:
    crt.Dialog.MessageBox("licens: " + str("utvärderingslicens" in str(e)))
"#;

const VBS: &str = r#"Set a = CreateObject("VRALib.Agent")
key = crt.Arguments(0) : pw = crt.Arguments(1)
a.RemoveAllKeys
On Error Resume Next
a.AddKey key, "fel"
If Err.Number <> 0 Then crt.Dialog.MessageBox "fel lösenfras"
Err.Clear
On Error GoTo 0
a.AddKey key, pw
k = a.Keys
crt.Dialog.MessageBox (UBound(k) + 1) & " " & k(0)
a.RemoveKey key & ".pub"
crt.Dialog.MessageBox UBound(a.Keys) + 1
On Error Resume Next
Set l = CreateObject("VRALib.License")
crt.Dialog.MessageBox "licens: " & (InStr(Err.Description, "utvärderingslicens") > 0)
"#;

const JS: &str = r#"var a = new ActiveXObject("VRALib.Agent");
var key = crt.Arguments.GetArg(0), pw = crt.Arguments.GetArg(1);
a.RemoveAllKeys();
try { a.AddKey(key, "fel"); } catch (e) { crt.Dialog.MessageBox("fel lösenfras"); }
a.AddKey(key, pw);
var k = new VBArray(a.Keys()).toArray();
crt.Dialog.MessageBox(k.length + " " + k[0]);
a.RemoveKey(key + ".pub");
crt.Dialog.MessageBox(String(new VBArray(a.Keys()).toArray().length));
try { new ActiveXObject("VRALib.License"); } catch (e) { crt.Dialog.MessageBox("licens: " + (e.message.indexOf("utvärderingslicens") >= 0 ? "True" : "False")); }
"#;

type Start = fn(ScriptOptions, std::sync::Arc<dyn remotish_pyscript::ScriptHost>) -> ScriptRun;

#[test]
fn vralib_agent_add_list_remove_in_three_languages() {
    let keygen = std::path::Path::new(r"C:\Windows\System32\OpenSSH\ssh-keygen.exe");
    if !keygen.exists() {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "ssh-keygen saknas");
        return;
    }
    let dir = temp_dir("vralib-agentobj");
    let key = dir.join("id_ed25519");
    assert!(
        std::process::Command::new(keygen)
            .args(["-q", "-t", "ed25519", "-N", "hemligt", "-C", "vralib-agent", "-f"])
            .arg(&key)
            .status()
            .unwrap()
            .success()
    );
    let fp = russh::keys::load_public_key(key.with_extension("pub")).unwrap().fingerprint(russh::keys::HashAlg::Sha256).to_string();
    // Egen agent (russh:s agentserver) på ett namngivet rör.
    let pipe = format!(r"\\.\pipe\remotish-vralib-agentobj-{}", std::process::id());
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let first = tokio::net::windows::named_pipe::ServerOptions::new().first_pipe_instance(true).create(&pipe).unwrap();
        let incoming = futures::stream::unfold((first, pipe.clone()), |(server, name)| async move {
            server.connect().await.ok()?;
            let next = tokio::net::windows::named_pipe::ServerOptions::new().create(&name).ok()?;
            Some((Ok(server), (next, name)))
        });
        tokio::spawn(russh::keys::agent::server::serve(Box::pin(incoming), ()));
    });
    // SAFETY: det här testprogrammet har bara det här testet.
    unsafe { std::env::set_var("SSH_AUTH_SOCK", &pipe) };
    let args = vec![key.display().to_string(), "hemligt".to_string()];
    let starts: [(&str, Start, &str, bool); 3] = [
        ("agent.py", ScriptRun::start_with, PY, true),
        ("agent.vbs", ScriptRun::start_vbscript, VBS, remotish_pyscript::vbscript_available()),
        ("agent.js", ScriptRun::start_jscript, JS, remotish_pyscript::jscript_available()),
    ];
    for (file, start, src, available) in starts {
        if !available {
            continue;
        }
        let h = FakeHost::new(vec![FakeTab::new("t1", true)]);
        let r = h.run_with(start, ScriptOptions { source: src.into(), path: file.into(), args: args.clone(), ..Default::default() });
        finish(&r).unwrap_or_else(|e| panic!("{file}: {e} {:?}", h.messages()));
        assert_eq!(h.messages(), [
            "fel lösenfras".to_string(),
            format!("1 ssh-ed25519 {fp}"),
            "0".into(),
            "licens: True".into(),
        ], "{file}");
    }
    drop(rt);
}
