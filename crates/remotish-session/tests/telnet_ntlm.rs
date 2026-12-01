//! Telnet med NTLM-inloggning, dvs. Telnet-
//! alternativet AUTHENTICATION (RFC 2941) med typen NTLM enligt MS-TNAP. Klienten tar NTLM-meddelandena
//! från Windows SSPI (paketet NTLM, uttryckliga inloggningsuppgifter). Servern här är en falsk MS-TNAP-
//! server som kontrollerar ramningen (NTLM_CommandCode, NTLM_DataSize, NTLM_BufferType = 2, IAC dubblerade)
//! och gör en riktig NTLM-kontroll på serversidan med sspi-rs (`Ntlm::accept_security_context`) mot en
//! känd testanvändare och dess lösenord. Windows egen serversida (AcceptSecurityContext) kräver ett lokalt
//! konto, och sådana kan inte skapas utan administratörsrättigheter.

use remotish_core::{ConnectionSettings, Protocol};
use remotish_session::{ConnectParams, SessionEvent, SessionHandle, SessionHooks, spawn};
use sspi::{AuthIdentity, BufferType, CredentialUse, DataRepresentation, Ntlm, SecurityBuffer, SecurityStatus, ServerRequestFlags, Sspi, SspiImpl, Username};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const IAC: u8 = 255;
const DO: u8 = 253;
const WILL: u8 = 251;
const WONT: u8 = 252;
const SB: u8 = 250;
const SE: u8 = 240;
const AUTH: u8 = 37;
const NTLM: u8 = 15;
const USER: &str = "ntlmuser";
const DOMAIN: &str = "REMOTISHTEST";
const PASSWORD: &str = "Ntlm!Remotish2026";

#[derive(Debug, PartialEq)]
enum Msg {
    Cmd(u8, u8),
    Sub(Vec<u8>),
}

/// Läser nästa Telnet-kommando eller underförhandling (IAC IAC i underförhandlingen avkodas).
async fn next(s: &mut TcpStream, buf: &mut Vec<u8>) -> Msg {
    loop {
        if let Some(m) = parse(buf) {
            return m;
        }
        let mut b = [0u8; 4096];
        let n = tokio::time::timeout(Duration::from_secs(15), s.read(&mut b)).await.expect("tidsgräns i servern").unwrap();
        assert!(n > 0, "klienten stängde");
        buf.extend_from_slice(&b[..n]);
    }
}

fn parse(buf: &mut Vec<u8>) -> Option<Msg> {
    let start = buf.iter().position(|&b| b == IAC)?;
    buf.drain(..start);
    match *buf.get(1)? {
        SB => {
            let mut data = Vec::new();
            let mut i = 2;
            loop {
                match (buf.get(i)?, buf.get(i + 1)) {
                    (&IAC, Some(&SE)) => break,
                    (&IAC, Some(&IAC)) => {
                        data.push(IAC);
                        i += 2;
                    }
                    (&IAC, None) => return None,
                    (&b, _) => {
                        data.push(b);
                        i += 1;
                    }
                }
            }
            buf.drain(..i + 2);
            Some(Msg::Sub(data))
        }
        c @ (DO | WILL | WONT | 254) => {
            let o = *buf.get(2)?;
            buf.drain(..3);
            Some(Msg::Cmd(c, o))
        }
        _ => {
            buf.drain(..2);
            parse(buf)
        }
    }
}

/// MsvAvFlags (0x0006) med biten 0x2 ("MIC finns") i NTLMv2-svarets AV-par (MS-NLMP 2.2.2.1, 2.2.2.7).
fn mic_flag(auth: &[u8]) -> bool {
    let len = u16::from_le_bytes([auth[20], auth[21]]) as usize;
    let off = u32::from_le_bytes(auth[24..28].try_into().unwrap()) as usize;
    let Some(nt) = auth.get(off..off + len) else { return false };
    let mut i = 16 + 28;
    while i + 4 <= nt.len() {
        let id = u16::from_le_bytes([nt[i], nt[i + 1]]);
        let n = u16::from_le_bytes([nt[i + 2], nt[i + 3]]) as usize;
        if id == 0 {
            break;
        }
        if id == 6 && n == 4 {
            return u32::from_le_bytes(nt[i + 4..i + 8].try_into().unwrap()) & 2 != 0;
        }
        i += 4 + n;
    }
    false
}

fn escape(d: &[u8]) -> Vec<u8> {
    d.iter().flat_map(|&b| if b == IAC { vec![IAC, IAC] } else { vec![b] }).collect()
}

/// REPLY NTLM med kommandokod och (för CHALLENGE) NTLM_DataSize, NTLM_BufferType och data.
fn reply(code: u8, data: Option<&[u8]>) -> Vec<u8> {
    let mut p = vec![AUTH, 2, NTLM, 0, code];
    if let Some(d) = data {
        p.extend((d.len() as u32).to_le_bytes());
        p.extend(2u32.to_le_bytes());
        p.extend_from_slice(d);
    }
    let mut out = vec![IAC, SB];
    out.extend(escape(&p));
    out.extend([IAC, SE]);
    out
}

/// IS NTLM <kod> från klienten: kontrollerar fälten enligt MS-TNAP 2.2.2 och ger NTLM_Data.
fn ntlm_is(sub: &[u8], code: u8) -> Vec<u8> {
    assert_eq!(&sub[..5], &[AUTH, 0, NTLM, 0, code], "IS NTLM, modifier 0, kod {code}: {sub:?}");
    let size = u32::from_le_bytes(sub[5..9].try_into().unwrap()) as usize;
    assert_eq!(u32::from_le_bytes(sub[9..13].try_into().unwrap()), 2, "NTLM_BufferType = SECBUFFER_TOKEN");
    assert_eq!(sub.len(), 13 + size, "NTLM_DataSize stämmer");
    assert_eq!(&sub[13..21], b"NTLMSSP\0", "NTLM-meddelande");
    sub[13..].to_vec()
}

/// Falsk MS-TNAP-server: DO AUTHENTICATION, SEND NTLM, NTLM-utbytet med sspi-rs och sedan ACCEPT
/// ("Välkommen") eller REJECT ("login:"). Returnerar vad som hände.
async fn serve(mut s: TcpStream) -> &'static str {
    let mut buf = Vec::new();
    s.write_all(&[IAC, DO, AUTH]).await.unwrap();
    match next(&mut s, &mut buf).await {
        Msg::Cmd(WILL, AUTH) => {}
        Msg::Cmd(WONT, AUTH) => {
            s.write_all(b"\r\nlogin: ").await.unwrap();
            return "wont";
        }
        other => panic!("väntade WILL/WONT AUTHENTICATION: {other:?}"),
    }
    s.write_all(&[IAC, SB, AUTH, 1, NTLM, 0, IAC, SE]).await.unwrap();

    let mut ntlm = Ntlm::new();
    let identity = AuthIdentity { username: Username::new(USER, Some(DOMAIN)).unwrap(), password: PASSWORD.to_string().into() };
    let mut cred = ntlm.acquire_credentials_handle().with_credential_use(CredentialUse::Inbound).with_auth_data(&identity).execute(&mut ntlm).unwrap().credentials_handle;
    let mut accept = |ntlm: &mut Ntlm, token: Vec<u8>| -> Result<(SecurityStatus, Vec<u8>), String> {
        let mut input = vec![SecurityBuffer::new(token, BufferType::Token)];
        let mut output = vec![SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let builder = ntlm
            .accept_security_context()
            .with_credentials_handle(&mut cred)
            .with_context_requirements(ServerRequestFlags::ALLOCATE_MEMORY)
            .with_target_data_representation(DataRepresentation::Native)
            .with_input(&mut input)
            .with_output(&mut output);
        let r = ntlm.accept_security_context_impl(builder).map_err(|e| e.to_string())?.resolve_to_result().map_err(|e| e.to_string())?;
        Ok((r.status, std::mem::take(&mut output[0].buffer)))
    };

    let Msg::Sub(sub) = next(&mut s, &mut buf).await else { panic!("väntade IS NTLM_NEGOTIATE") };
    let negotiate = ntlm_is(&sub, 0);
    let (status, challenge) = accept(&mut ntlm, negotiate).expect("NEGOTIATE_MESSAGE godtas");
    assert_eq!(status, SecurityStatus::ContinueNeeded);
    s.write_all(&reply(1, Some(&challenge))).await.unwrap();

    let Msg::Sub(sub) = next(&mut s, &mut buf).await else { panic!("väntade IS NTLM_AUTHENTICATE") };
    let authenticate = ntlm_is(&sub, 2);
    // sspi-rs kontrollerar lösenordet genom MIC:en (NTLMv2-nyckeln ingår i den), så servern kräver att
    // klienten skickat en MIC (MsvAvFlags 0x2) och att användaren är testanvändaren.
    assert!(mic_flag(&authenticate), "Windows SSPI skickar MIC i AUTHENTICATE_MESSAGE");
    let result = accept(&mut ntlm, authenticate).and_then(|(st, _)| match st {
        SecurityStatus::CompleteNeeded | SecurityStatus::CompleteAndContinue => ntlm.complete_auth_token(&mut []).map_err(|e| e.to_string()),
        other => Ok(other),
    });
    let user = ntlm.query_context_names().ok().map(|n| match n.username.parts() {
        sspi::UsernameParts::DownLevelLogonName(p) => (p.account_name().to_string(), p.netbios_domain().unwrap_or_default().to_string()),
        sspi::UsernameParts::UserPrincipalName(p) => (p.account_name().to_string(), p.suffix().to_string()),
    });
    let verdict = match (result, user) {
        (Ok(SecurityStatus::Ok), Some((u, d))) if u.eq_ignore_ascii_case(USER) && d.eq_ignore_ascii_case(DOMAIN) => {
            s.write_all(&reply(3, None)).await.unwrap();
            s.write_all("\r\nVÄLKOMMEN ntlmuser\r\nC:\\> ".as_bytes()).await.unwrap();
            "accept"
        }
        other => {
            eprintln!("servern nekar: {other:?}");
            s.write_all(&reply(4, None)).await.unwrap();
            s.write_all(b"\r\nlogin: ").await.unwrap();
            "reject"
        }
    };
    // Håll anslutningen öppen tills klienten stänger.
    let mut b = [0u8; 256];
    while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(5), s.read(&mut b)).await {
        if n == 0 {
            break;
        }
    }
    verdict
}

async fn session(port: u16, user: Option<&str>, password: Option<&str>, ntlm: Option<bool>) -> (SessionHandle, SessionHooks) {
    let settings = ConnectionSettings { protocol: Protocol::Telnet, host: "127.0.0.1".into(), port: Some(port), username: user.map(str::to_string), domain: Some(DOMAIN.into()), telnet_ntlm: ntlm, ..Default::default() };
    let hooks = SessionHooks { trace: Some(Arc::new(AtomicBool::new(true))), ..Default::default() };
    let p = ConnectParams { settings, password: password.map(str::to_string), passphrase: None, known_hosts: std::env::temp_dir().join("remotish-ntlm-kh"), cols: 80, rows: 24, jump: None, hooks: hooks.clone() };
    (spawn(&tokio::runtime::Handle::current(), p).unwrap(), hooks)
}

async fn collect(h: &mut SessionHandle, until: &str) -> (String, Vec<String>) {
    let mut text = String::new();
    let mut status = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, h.events.recv()).await {
        match ev {
            SessionEvent::Data(d) => text.push_str(&String::from_utf8_lossy(&d)),
            SessionEvent::Status(m) => status.push(m),
            SessionEvent::Closed(m) => {
                status.push(format!("stängd: {m:?}"));
                break;
            }
            _ => {}
        }
        if text.contains(until) {
            break;
        }
    }
    (text, status)
}

async fn run(user: Option<&str>, password: Option<&str>, ntlm: Option<bool>, until: &str) -> (&'static str, String, Vec<String>, SessionHooks) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { serve(listener.accept().await.unwrap().0).await });
    let (mut h, hooks) = session(port, user, password, ntlm).await;
    let (text, status) = collect(&mut h, until).await;
    h.close();
    let verdict = tokio::time::timeout(Duration::from_secs(10), server).await.expect("servern blev klar").unwrap();
    (verdict, text, status, hooks)
}

/// Rätt lösenord: NEGOTIATE → CHALLENGE → AUTHENTICATE från Windows SSPI, sspi-rs godkänner NTLMv2-
/// svaret och servern svarar NTLM_ACCEPT.
#[tokio::test(flavor = "multi_thread")]
async fn telnet_ntlm_login_accepted() {
    let (verdict, text, status, hooks) = run(Some(USER), Some(PASSWORD), None, "C:\\>").await;
    assert_eq!(verdict, "accept", "{text}\n{status:?}");
    assert!(text.contains("VÄLKOMMEN ntlmuser"), "{text}");
    assert!(status.iter().any(|s| s == "NTLM-inloggningen godtogs av servern"), "{status:?}");
    for line in ["[spårning] RCVD DO AUTHENTICATION", "[spårning] SENT WILL AUTHENTICATION", "[spårning] RCVD SB AUTHENTICATION SEND NTLM 0", "[spårning] SENT SB AUTHENTICATION IS NTLM NTLM_NEGOTIATE", "[spårning] RCVD SB AUTHENTICATION REPLY NTLM NTLM_CHALLENGE", "[spårning] SENT SB AUTHENTICATION IS NTLM NTLM_AUTHENTICATE", "[spårning] RCVD SB AUTHENTICATION REPLY NTLM NTLM_ACCEPT"] {
        assert!(text.contains(line), "{line} saknas: {text}");
    }
    assert_eq!(hooks.stats.snapshot().0.auth_method.as_deref(), Some("NTLM (MS-TNAP)"));
}

/// Fel lösenord: sspi-rs nekar NTLMv2-svaret, servern svarar NTLM_REJECT och visar inloggningsprompten.
#[tokio::test(flavor = "multi_thread")]
async fn telnet_ntlm_wrong_password_rejected() {
    let (verdict, text, status, hooks) = run(Some(USER), Some("Fel!Losenord"), None, "login:").await;
    assert_eq!(verdict, "reject", "{text}\n{status:?}");
    assert!(status.iter().any(|s| s == "NTLM-inloggningen nekades av servern"), "{status:?}");
    assert!(text.contains("login:") && !text.contains("VÄLKOMMEN"), "{text}");
    assert_eq!(hooks.stats.snapshot().0.auth_method.as_deref(), Some("NTLM nekad"));
}

/// Fel användare (okänd för servern) nekas också.
#[tokio::test(flavor = "multi_thread")]
async fn telnet_ntlm_wrong_user_rejected() {
    let (verdict, text, status, _) = run(Some("annan"), Some(PASSWORD), None, "login:").await;
    assert_eq!(verdict, "reject", "{text}\n{status:?}");
}

/// "Enable NTLM authentication" urkryssat: WONT AUTHENTICATION och ingen NTLM.
#[tokio::test(flavor = "multi_thread")]
async fn telnet_ntlm_disabled_sends_wont() {
    let (verdict, text, _, _) = run(Some(USER), Some(PASSWORD), Some(false), "login:").await;
    assert_eq!(verdict, "wont", "{text}");
    assert!(text.contains("[spårning] SENT WONT AUTHENTICATION"), "{text}");
}
