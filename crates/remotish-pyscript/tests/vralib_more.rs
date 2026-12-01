//! VRALib mot OpenSSH (`REMOTISH_TEST_SSH`): `TryAllAgentKeys` med nycklar i en SSH-agent
//! (egen agent på ett namngivet rör via `SSH_AUTH_SOCK`, samma agentklient som appens sessioner)
//! och `PortForwardObject.Application`, som startas när vidarebefordran lyssnar – utan fönster i
//! bakgrundsläget. Eget testprogram: testet sätter miljövariabler för processen.
#![cfg(windows)]

mod common;

use std::time::Duration;

use common::{FakeHost, FakeTab, finish, temp_dir};

fn ssh_env() -> Option<(String, u16, String, String)> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_SSH") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men REMOTISH_TEST_SSH är inte satt");
        return None;
    };
    let p: Vec<&str> = spec.splitn(4, ',').collect();
    Some((p[0].into(), p[1].parse().unwrap(), p[2].into(), p[3].into()))
}

#[test]
fn vralib_agent_keys_and_forward_application() {
    let Some((host, port, user, pw)) = ssh_env() else { return };
    let keygen = std::path::Path::new(r"C:\Windows\System32\OpenSSH\ssh-keygen.exe");
    if !keygen.exists() {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "ssh-keygen saknas");
        return;
    }
    // SAFETY: det här testprogrammet har bara det här testet; inga andra trådar läser miljön än.
    unsafe {
        std::env::set_var("REMOTISH_BACKGROUND_WINDOW", "1");
    }
    let dir = temp_dir("vralib-agent");
    let rt = tokio::runtime::Runtime::new().unwrap();
    // Egen agent (russh:s agentserver) på ett namngivet rör, som Pageant/OpenSSH-agenten.
    let pipe = format!(r"\\.\pipe\remotish-vralib-agent-{}", std::process::id());
    let key_path = dir.join("id_ed25519");
    assert!(
        std::process::Command::new(keygen)
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "remotish-vralib-agent", "-f"])
            .arg(&key_path)
            .status()
            .unwrap()
            .success()
    );
    let public = std::fs::read_to_string(key_path.with_extension("pub")).unwrap();
    rt.block_on(async {
        let first = tokio::net::windows::named_pipe::ServerOptions::new().first_pipe_instance(true).create(&pipe).unwrap();
        let incoming = futures::stream::unfold((first, pipe.clone()), |(server, name)| async move {
            server.connect().await.ok()?;
            let next = tokio::net::windows::named_pipe::ServerOptions::new().create(&name).ok()?;
            Some((Ok(server), (next, name)))
        });
        tokio::spawn(russh::keys::agent::server::serve(Box::pin(incoming), ()));
        let key = russh::keys::load_secret_key(&key_path, None).unwrap();
        let mut agent = russh::keys::agent::client::AgentClient::connect_named_pipe(&pipe).await.unwrap();
        agent.add_identity(&key, &[]).await.unwrap();
    });
    // SAFETY: som ovan.
    unsafe { std::env::set_var("SSH_AUTH_SOCK", &pipe) };

    let out = dir.join("port.txt");
    let h = FakeHost::new(vec![FakeTab::new("t1", true)]);
    let src = format!(
        r#"import win32com.client
D = win32com.client.Dispatch
kh = r"{kh}"
c = D("VRALib.Connection")
c.HostKeyDatabasePath = kh
c.AutoAcceptHostKey = True
c.Username = "{user}"
c.Password = "{pw}"
c.Connect("{host}:{port}")
x = c.Exec("mkdir -p ~/.ssh && echo '{public}' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys")
c.Disconnect()

a = D("VRALib.Connection")
a.HostKeyDatabasePath = kh
a.Username = "{user}"
a.AuthenticationMethods = "publickey"
try:
    a.Connect("{host}:{port}")
    crt.Dialog.MessageBox("utan agent ansluten")
except ScriptError as e:
    crt.Dialog.MessageBox("utan agent nekad")
a.TryAllAgentKeys = True
pf = D("VRALib.PortForwardObject")
pf.BindAddress = "127.0.0.1:0"
pf.DestinationAddress = "127.0.0.1:2222"
pf.Application = "cmd.exe"
pf.Arguments = r'/d /c echo %PORT%> "{out}"'
a.PortForwards.Add(pf)
a.Connect("{host}:{port}")
crt.Dialog.MessageBox("med agent %s %d" % (a.IsConnected, pf.BoundPort))
crt.Screen.WaitForString("klar")
a.Disconnect()
"#,
        kh = dir.join("kh").display(),
        public = public.trim(),
        out = out.display(),
    );
    let run = h.run_source(&src);
    h.wait_until("anslutningen med agenten", Duration::from_secs(60), |h| h.messages().len() >= 2 || run.finished().is_some());
    let m = h.messages();
    assert_eq!(m.first().map(String::as_str), Some("utan agent nekad"), "{m:?} {:?}", run.finished());
    let bound: u16 = m[1].strip_prefix("med agent True ").expect(&m[1]).parse().unwrap();
    // Programmet startades med den bundna porten.
    let end = std::time::Instant::now() + Duration::from_secs(15);
    let mut text = String::new();
    while std::time::Instant::now() < end {
        text = std::fs::read_to_string(&out).unwrap_or_default();
        if !text.trim().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(text.trim(), bound.to_string());
    let f = run.feeder();
    h.wait_until("skriptet väntar", Duration::from_secs(30), |_| f.is_waiting(0));
    h.emit(0, "klar");
    finish(&run).unwrap();
    // Nyckeln tas bort från servern igen.
    let cleanup = h.run_source(&format!(
        "import win32com.client\nc = win32com.client.Dispatch('VRALib.Connection')\nc.HostKeyDatabasePath = r'{}'\nc.Username = '{user}'\nc.Password = '{pw}'\nc.Connect('{host}:{port}')\nc.Exec(\"sed -i '/remotish-vralib-agent/d' ~/.ssh/authorized_keys\")\n",
        dir.join("kh").display()
    ));
    finish(&cleanup).unwrap();
}
