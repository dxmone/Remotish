//! GSSAPI/Kerberos-inloggning (`gssapi-with-mic`, RFC 4462) mot OpenSSH med
//! GSSAPIAuthentication och en keytab från Samba-KDC:n (containrarna remotish-gssapi och
//! remotish-ad-rocket, se tests/docker/gssapi och scripts/verify.ps1). Datorn är inte med i domänen,
//! så Windows SSPI hittar ingen KDC för ROCKETAD.LOCALHOST; den inbyggda Kerberos-klienten (sspi-rs)
//! med KDC-adress loggar in, och `auto` provar SSPI först och faller sedan tillbaka på den.
//!
//! `REMOTISH_TEST_GSSAPI` = `värd,port,användare,principal,lösenord,kdc,container` (värden är `sshkrb.localhost`,
//! som Windows löser till 127.0.0.1 utan hosts-fil; SPN `host/sshkrb.localhost`).

use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::{ConnectParams, SessionEvent, SessionHandle, SessionHooks, spawn};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

struct Server {
    host: String,
    port: u16,
    user: String,
    principal: String,
    password: String,
    kdc: String,
}

fn server() -> Option<Server> {
    let Ok(spec) = std::env::var("REMOTISH_TEST_GSSAPI") else {
        assert!(std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_none(), "integrationstestet krävs men REMOTISH_TEST_GSSAPI är inte satt");
        eprintln!("hoppar över: REMOTISH_TEST_GSSAPI är inte satt");
        return None;
    };
    let v: Vec<&str> = spec.split(',').collect();
    Some(Server { host: v[0].into(), port: v[1].parse().unwrap(), user: v[2].into(), principal: v[3].into(), password: v[4].into(), kdc: v[5].into() })
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("remotish-gss-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()))
}

fn settings(srv: &Server, method: Option<&str>, kdc: bool, spn: Option<&str>) -> ConnectionSettings {
    let mut s = ConnectionSettings { protocol: Protocol::Ssh, host: srv.host.clone(), port: Some(srv.port), username: Some(srv.user.clone()), ..Default::default() };
    s.ssh.gssapi = true;
    s.ssh.gssapi_method = method.map(str::to_string);
    s.ssh.gssapi_principal = Some(srv.principal.clone());
    s.ssh.gssapi_kdc = kdc.then(|| srv.kdc.clone());
    s.ssh.gssapi_spn = spn.map(str::to_string);
    s
}

async fn run(s: ConnectionSettings, password: &str) -> (SessionHandle, String, Vec<SessionEvent>, SessionHooks) {
    let hooks = SessionHooks { trace: Some(Arc::new(AtomicBool::new(true))), ..Default::default() };
    let p = ConnectParams { settings: s, password: Some(password.into()), passphrase: None, known_hosts: temp("kh"), cols: 100, rows: 30, jump: None, hooks: hooks.clone() };
    let mut h = spawn(&tokio::runtime::Handle::current(), p).unwrap();
    let (text, events) = collect(&mut h, 40, |_, e| matches!(e, SessionEvent::Connected | SessionEvent::Closed(_))).await;
    (h, text, events, hooks)
}

async fn collect(h: &mut SessionHandle, secs: u64, mut done: impl FnMut(&str, &SessionEvent) -> bool) -> (String, Vec<SessionEvent>) {
    let mut text = String::new();
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, h.events.recv()).await {
        if let SessionEvent::Data(d) = &ev {
            text.push_str(&String::from_utf8_lossy(d));
        }
        let stop = done(&text, &ev);
        events.push(ev);
        if stop {
            break;
        }
    }
    (text, events)
}

fn closed_with(events: &[SessionEvent], what: &str) -> bool {
    events.iter().any(|e| matches!(e, SessionEvent::Closed(Some(m)) if m.contains(what)))
}

/// Den inbyggda Kerberos-klienten: AS/TGS mot Samba-KDC:n, AP-REQ/AP-REP med OpenSSH och MIC:en
/// godkänns; skalet körs som det lokala kontot för principalen.
#[tokio::test(flavor = "multi_thread")]
async fn gssapi_with_mic_builtin_kerberos_logs_in() {
    let Some(srv) = server() else { return };
    let (mut h, text, events, hooks) = run(settings(&srv, Some("builtin"), true, None), &srv.password).await;
    assert!(events.contains(&SessionEvent::Connected), "{text}\n{events:?}");
    assert!(text.contains("[spårning] Autentisering: gssapi-with-mic (Kerberos, SPN host/sshkrb.localhost)"), "{text}");
    assert!(text.contains("[spårning] Autentiserad (gssapi-with-mic (inbyggd Kerberos (sspi-rs)))"), "{text}");
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.starts_with("Autentiserad med GSSAPI/Kerberos"))), "{events:?}");
    let (info, _, _) = hooks.stats.snapshot();
    assert_eq!(info.auth_method.as_deref(), Some("gssapi-with-mic (inbyggd Kerberos (sspi-rs))"));
    h.send(b"echo GSS_$((40+2)) $(whoami)\r".to_vec());
    let (out, _) = collect(&mut h, 20, |t, _| t.contains("GSS_42 ")).await;
    assert!(out.contains(&format!("GSS_42 {}", srv.user)), "{out}");
    h.close();
}

/// `auto` (standard, automatisk identifiering): Windows SSPI provas först. Utanför domänen
/// misslyckas det (ingen KDC för realmen), och med en KDC angiven tar den inbyggda klienten över.
#[tokio::test(flavor = "multi_thread")]
async fn gssapi_auto_tries_sspi_then_builtin() {
    let Some(srv) = server() else { return };
    let started = std::time::Instant::now();
    let (h, text, events, _) = run(settings(&srv, None, true, Some("host@$(HOST)")), &srv.password).await;
    assert!(events.contains(&SessionEvent::Connected), "{text}\n{events:?}");
    assert!(text.contains("[spårning] Windows SSPI: Kerberos:"), "SSPI provades först: {text}");
    assert!(text.contains("provar den inbyggda Kerberos-klienten"), "{text}");
    assert!(text.contains("(gssapi-with-mic (inbyggd Kerberos (sspi-rs)))"), "{text}");
    eprintln!("auto: {:?}", started.elapsed());
    h.close();
}

/// Bara Windows SSPI ("MS Kerberos") på en dator utanför domänen: inloggningen misslyckas med
/// SSPI:s fel och inga andra metoder finns (servern tillåter bara GSSAPI).
#[tokio::test(flavor = "multi_thread")]
async fn gssapi_sspi_only_reports_windows_error() {
    let Some(srv) = server() else { return };
    let (_, text, events, _) = run(settings(&srv, Some("sspi"), true, None), &srv.password).await;
    assert!(closed_with(&events, "Autentiseringen misslyckades"), "{text}\n{events:?}");
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.starts_with("GSSAPI misslyckades: Kerberos:") && m.contains("0x8009"))), "SSPI-felet visas: {events:?}");
    for e in &events {
        if let SessionEvent::Status(m) = e {
            eprintln!("status: {m}");
        }
    }
}

/// Fel lösenord (KDC:n nekar förautentiseringen) och fel SPN (okänd tjänst i KDC:n) ger ingen
/// inloggning; utan principal/KDC säger den inbyggda klienten vad som saknas.
#[tokio::test(flavor = "multi_thread")]
async fn gssapi_wrong_password_or_spn_fails() {
    let Some(srv) = server() else { return };
    let (_, text, events, _) = run(settings(&srv, Some("builtin"), true, None), "Fel!Losenord1").await;
    assert!(closed_with(&events, "Autentiseringen misslyckades"), "{text}\n{events:?}");
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.starts_with("GSSAPI misslyckades: Kerberos:"))), "{events:?}");

    let (_, text, events, _) = run(settings(&srv, Some("builtin"), true, Some("host@okand-$(PORT).localhost")), &srv.password).await;
    assert!(closed_with(&events, "Autentiseringen misslyckades"), "{text}\n{events:?}");
    assert!(text.contains(&format!("SPN host/okand-{}.localhost", srv.port)), "{text}");

    let mut s = settings(&srv, Some("builtin"), false, None);
    s.ssh.gssapi_principal = None;
    let (_, _, events, _) = run(s, &srv.password).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Status(m) if m.contains("kräver en KDC-adress"))), "{events:?}");
}

/// Kerberos-nyckelutbyte (RFC 4462 2, `GSSAPIKeyExchange yes` i Debians OpenSSH) och inloggningen
/// `gssapi-keyex` med samma kontext: KEXGSS_INIT/COMPLETE, serverns MIC över utbytets hash godkänns.
#[tokio::test(flavor = "multi_thread")]
async fn gssapi_keyex_with_builtin_kerberos() {
    let Some(srv) = server() else { return };
    let mut s = settings(&srv, Some("builtin"), true, None);
    s.ssh.gssapi_keyex = true;
    let (mut h, text, events, hooks) = run(s, &srv.password).await;
    assert!(events.contains(&SessionEvent::Connected), "{text}\n{events:?}");
    assert!(text.contains("[spårning] Nyckelutbytet gjordes med GSSAPI; autentisering: gssapi-keyex"), "{text}");
    let (info, _, _) = hooks.stats.snapshot();
    assert_eq!(info.auth_method.as_deref(), Some("gssapi-keyex (inbyggd Kerberos (sspi-rs))"), "{text}");
    assert!(info.kex.as_deref().is_some_and(|k| k.starts_with("gss-") && k.ends_with("-toWM5Slw5Ew8Mqkay+al2g==")), "{info:?}");
    h.send(b"echo KEX_$((40+2))\r".to_vec());
    let (out, _) = collect(&mut h, 20, |t, _| t.contains("KEX_42")).await;
    assert!(out.contains("KEX_42"), "{out}");
    h.close();
}

/// Delegering ("Delegation: Full") i den inbyggda klienten: en vidarebefordrad TGT i KRB-CRED i
/// autentiserarens checksumma; sshd sparar den och `klist` i sessionen visar krbtgt-biljetten. Utan
/// delegering finns ingen biljett. Gäller både gssapi-with-mic och gssapi-keyex.
#[tokio::test(flavor = "multi_thread")]
async fn gssapi_delegation_forwards_tgt() {
    let Some(srv) = server() else { return };
    let realm = srv.principal.rsplit_once('@').unwrap().1.to_string();
    for (keyex, delegate) in [(false, true), (true, true), (false, false)] {
        let mut s = settings(&srv, Some("builtin"), true, None);
        s.ssh.gssapi_keyex = keyex;
        s.ssh.gssapi_delegation = delegate.then(|| "full".to_string());
        let (mut h, text, events, _) = run(s, &srv.password).await;
        assert!(events.contains(&SessionEvent::Connected), "keyex {keyex}: {text}\n{events:?}");
        h.send(b"klist 2>&1; echo KLIST_$((40+2))\r".to_vec());
        let (out, _) = collect(&mut h, 20, |t, _| t.contains("KLIST_42")).await;
        let ticket = format!("krbtgt/{realm}@{realm}");
        if delegate {
            assert!(out.contains(&ticket) && out.contains(&srv.principal), "keyex {keyex}: vidarebefordrad TGT saknas: {out}");
        } else {
            assert!(!out.contains(&ticket), "utan delegering ingen biljett: {out}");
        }
        h.close();
    }
}

/// Det föråldrade GSSAPI-alternativet är den gamla metoden `gssapi` (utkastet före RFC 4462, utan
/// MIC). OpenSSH har tagit bort den; servern (Debians OpenSSH med nyckelutbytespatchen) erbjuder bara
/// `gssapi-keyex` och `gssapi-with-mic`, som OpenSSH-klienten i containern visar.
#[test]
fn openssh_offers_no_deprecated_gssapi_method() {
    let Some(srv) = server() else { return };
    let spec = std::env::var("REMOTISH_TEST_GSSAPI").unwrap();
    let Some(container) = spec.split(',').nth(6) else { panic!("REMOTISH_TEST_GSSAPI saknar containerns namn (7:e fältet)") };
    let script = "printf '%s\n' \"$1\" | kinit \"$2\" >/dev/null && ssh -v -o BatchMode=yes -o StrictHostKeyChecking=no -o GSSAPIAuthentication=yes -o PreferredAuthentications=none -p 2222 \"$3@sshkrb.localhost\" true 2>&1 | grep 'Authentications that can continue'";
    let mut cmd = std::process::Command::new("docker");
    cmd.args(["exec", container, "sh", "-c", script, "sh", &srv.password, &srv.principal, &srv.user]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let out = cmd.output().expect("docker");
    let text = String::from_utf8_lossy(&out.stdout);
    let methods: Vec<&str> = text.rsplit("continue: ").next().unwrap_or_default().trim().split(',').collect();
    assert!(methods.contains(&"gssapi-keyex") && methods.contains(&"gssapi-with-mic"), "{text}");
    assert!(!methods.contains(&"gssapi"), "den gamla metoden gssapi erbjuds: {text}");
}
