//! Inloggning med den inloggade Windows-användaren (inloggningsuppgift "SSO") i den inbäddade
//! klienten.
//!
//! IronRDP:s CredSSP (sspi-rs) kräver användarnamn och lösenord (eller smartkort); den kan inte använda
//! Windows inloggningsuppgifter. Här görs i stället CredSSP (MS-CSSP) med Windows egen SSPI:
//! `AcquireCredentialsHandleW("Negotiate")` utan uppgifter ger den inloggades Kerberos/NTLM, och
//! `InitializeSecurityContextW` med SPN `TERMSRV/<värd>` ger SPNEGO-tokens. Hashen över TLS-nyckeln
//! (`pubKeyAuth`, MS-CSSP 3.1.5: SHA-256 över "CredSSP Client-To-Server Binding Hash\0", klientens
//! nonce och serverns publika nyckel, version 5 och senare; äldre versioner ekar nyckeln) och
//! inloggningsuppgifterna krypteras med `EncryptMessage`.
//!
//! Ett program utanför LSA kan aldrig läsa den inloggades lösenord (Windows egen CredSSP-modul gör
//! delegeringen inuti LSA). Därför skickas `TSCredentials` med tomma `TSPasswordCreds` – Restricted
//! Admin (MS-CSSP 2.2.1.2.1, "credential-less logon")
//! – och X.224-förfrågan får flaggan `RESTRICTED_ADMIN_MODE_REQUIRED` (MS-RDPBCGR 2.2.1.1.1). Servern
//! loggar då in med nätverksinloggningen från Kerberos/NTLM. Det kräver att servern tillåter Restricted
//! Admin (`DisableRestrictedAdmin` = 0) och att användaren är administratör där; annars nekar servern.

use ironrdp_connector::sspi::credssp::{CredSspMode, TsRequest, write_ts_credentials};
use ironrdp_connector::sspi::{AuthIdentityBuffers, CredentialsBuffers};

const CLIENT_SERVER_MAGIC: &[u8] = b"CredSSP Client-To-Server Binding Hash\0";
const SERVER_CLIENT_MAGIC: &[u8] = b"CredSSP Server-To-Client Binding Hash\0";
/// Högsta CredSSP-versionen som klienten skickar (MS-CSSP 2.2.1).
const VERSION: u32 = 6;

/// SHA-256 över magiska strängen, nonce och serverns publika nyckel (MS-CSSP 3.1.5, version 5+).
pub fn binding_hash(magic: &[u8], nonce: &[u8; 32], public_key: &[u8]) -> Vec<u8> {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(magic);
    ctx.update(nonce);
    ctx.update(public_key);
    ctx.finish().as_ref().to_vec()
}

/// Säkerhetskontexten (Windows SSPI i drift, något annat i tester).
pub trait Security {
    /// Ett steg i förhandlingen. Returnerar token att skicka och om kontexten är klar.
    fn step(&mut self, input: Option<&[u8]>) -> Result<(Vec<u8>, bool), String>;
    fn encrypt(&mut self, data: &[u8]) -> Result<Vec<u8>, String>;
    fn decrypt(&mut self, data: &[u8]) -> Result<Vec<u8>, String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Negotiating,
    WaitPubKey,
    Done,
}

/// Nästa meddelande till servern.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Send(Vec<u8>),
    /// Sista meddelandet (`authInfo`); CredSSP är klart när det skickats.
    Finish(Vec<u8>),
}

/// CredSSP-klienten utan nätverk: `start` ger första `TSRequest`, `step` tar serverns svar.
pub struct CredsspClient<S: Security> {
    sec: S,
    public_key: Vec<u8>,
    nonce: [u8; 32],
    state: State,
    peer_version: u32,
}

impl<S: Security> CredsspClient<S> {
    pub fn new(sec: S, public_key: Vec<u8>) -> Result<Self, String> {
        let mut nonce = [0u8; 32];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut nonce).map_err(|_| "Kunde inte skapa slumptal för CredSSP".to_owned())?;
        Ok(Self { sec, public_key, nonce, state: State::Negotiating, peer_version: VERSION })
    }

    fn encode(&self, nego: Option<Vec<u8>>, pub_key_auth: Option<Vec<u8>>, auth_info: Option<Vec<u8>>) -> Result<Vec<u8>, String> {
        let req = TsRequest {
            version: VERSION,
            nego_tokens: nego.filter(|t| !t.is_empty()),
            auth_info,
            pub_key_auth,
            error_code: None,
            client_nonce: (self.peer_version >= 5).then_some(self.nonce),
        };
        let mut out = Vec::new();
        req.encode_ts_request(&mut out).map_err(|e| format!("CredSSP: {e}"))?;
        Ok(out)
    }

    /// Första meddelandet (klientens första SPNEGO-token).
    pub fn start(&mut self) -> Result<Vec<u8>, String> {
        let (token, _) = self.sec.step(None)?;
        self.encode(Some(token), None, None)
    }

    fn client_pub_key_auth(&mut self) -> Result<Vec<u8>, String> {
        let plain = if self.peer_version >= 5 { binding_hash(CLIENT_SERVER_MAGIC, &self.nonce, &self.public_key) } else { self.public_key.clone() };
        self.sec.encrypt(&plain)
    }

    /// Vad servern ska svara med i `pubKeyAuth` (version 5+: hashen åt andra hållet; äldre: nyckeln
    /// med första byten ökad med ett).
    fn expected_server_pub_key(&self) -> Vec<u8> {
        if self.peer_version >= 5 {
            binding_hash(SERVER_CLIENT_MAGIC, &self.nonce, &self.public_key)
        } else {
            let mut k = self.public_key.clone();
            if let Some(b) = k.first_mut() {
                *b = b.wrapping_add(1);
            }
            k
        }
    }

    pub fn step(&mut self, input: &[u8]) -> Result<Next, String> {
        let req = TsRequest::from_buffer(input).map_err(|e| format!("Ogiltigt CredSSP-meddelande från servern: {e}"))?;
        if let Some(code) = req.error_code.filter(|c| c.0 != 0) {
            return Err(format!("Servern avbröt inloggningen med Windows-kontot (CredSSP-fel {:#010x})", code.0));
        }
        self.peer_version = req.version.min(VERSION);
        match self.state {
            State::Negotiating => {
                let (token, done) = self.sec.step(req.nego_tokens.as_deref())?;
                if !done {
                    return Ok(Next::Send(self.encode(Some(token), None, None)?));
                }
                let pk = self.client_pub_key_auth()?;
                self.state = State::WaitPubKey;
                Ok(Next::Send(self.encode(Some(token), Some(pk), None)?))
            }
            State::WaitPubKey => {
                let enc = req.pub_key_auth.ok_or("Servern skickade ingen bekräftelse av TLS-nyckeln (pubKeyAuth)")?;
                let plain = self.sec.decrypt(&enc)?;
                if plain != self.expected_server_pub_key() {
                    return Err("Serverns bekräftelse av TLS-nyckeln stämmer inte (möjlig mellanhand) – avbryter".into());
                }
                // Restricted Admin: tomma TSPasswordCreds (inget lösenord lämnar datorn).
                let creds = write_ts_credentials(&CredentialsBuffers::AuthIdentity(AuthIdentityBuffers::default()), CredSspMode::CredentialLess)
                    .map_err(|e| format!("CredSSP: {e}"))?;
                let enc = self.sec.encrypt(&creds)?;
                self.state = State::Done;
                Ok(Next::Finish(self.encode(None, None, Some(enc))?))
            }
            State::Done => Err("CredSSP är redan klart".into()),
        }
    }
}

/// Sätter `RESTRICTED_ADMIN_MODE_REQUIRED` (0x01) i `RDP_NEG_REQ` sist i en X.224 Connection Request
/// (typ 0x01, flaggor, längd 8, begärda protokoll). Returnerar falskt om PDU:n inte ser ut så.
pub fn require_restricted_admin(pdu: &mut [u8]) -> bool {
    let n = pdu.len();
    if n < 8 + 7 || pdu[n - 8] != 0x01 || pdu[n - 6..n - 4] != [8, 0] {
        return false;
    }
    pdu[n - 7] |= 0x01;
    true
}

#[cfg(windows)]
pub mod windows {
    //! Windows SSPI (`secur32.dll`) med den inloggades inloggningsuppgifter.
    use super::Security;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Security::Authentication::Identity::*;
    use windows_sys::Win32::Security::Credentials::SecHandle;

    const SEC_E_OK: i32 = 0;
    const SEC_I_CONTINUE_NEEDED: i32 = 0x0009_0312;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn sspi_err(what: &str, code: i32) -> String {
        let hint = match code as u32 {
            0x8009_030C => " (inloggningen nekades)",
            0x8009_0311 => " (ingen domänkontrollant kunde nås)",
            0x8009_0303 => " (servern är okänd för Kerberos – kontrollera värdnamnet)",
            0x8009_030E => " (Windows har inga inloggningsuppgifter som servern kan använda, t.ex. ett Microsoft-konto utan domän eller begränsad NTLM)",
            _ => "",
        };
        format!("{what} misslyckades med Windows-kontot: {:#010x}{hint}", code as u32)
    }

    fn handle_set(h: &SecHandle) -> bool {
        h.dwLower != 0 || h.dwUpper != 0
    }

    /// Sida i Negotiate: klient (`InitializeSecurityContextW`) eller, i tester, server (`AcceptSecurityContext`).
    pub struct Sspi {
        cred: SecHandle,
        ctx: SecHandle,
        target: Vec<u16>,
        server: bool,
    }

    impl Sspi {
        /// Klient med den inloggades uppgifter mot `target` (SPN, t.ex. `TERMSRV/server.domän`).
        pub fn client(target: &str) -> Result<Self, String> {
            Self::new(target, false)
        }

        /// Server (för tester av hela utbytet på samma dator).
        #[cfg(test)]
        pub fn server() -> Result<Self, String> {
            Self::new("", true)
        }

        fn new(target: &str, server: bool) -> Result<Self, String> {
            let package = wide("Negotiate");
            let mut cred = SecHandle { dwLower: 0, dwUpper: 0 };
            let mut expiry = 0i64;
            // Inga uppgifter (`pauthdata` null) = den inloggade användarens.
            let status = unsafe {
                AcquireCredentialsHandleW(
                    null(),
                    package.as_ptr(),
                    if server { SECPKG_CRED_INBOUND } else { SECPKG_CRED_OUTBOUND },
                    null(),
                    null(),
                    None,
                    null(),
                    &mut cred,
                    &mut expiry,
                )
            };
            if status != SEC_E_OK {
                return Err(sspi_err("AcquireCredentialsHandle", status));
            }
            Ok(Self { cred, ctx: SecHandle { dwLower: 0, dwUpper: 0 }, target: wide(target), server })
        }

        fn sizes(&self) -> Result<SecPkgContext_Sizes, String> {
            let mut sizes = SecPkgContext_Sizes { cbMaxToken: 0, cbMaxSignature: 0, cbBlockSize: 0, cbSecurityTrailer: 0 };
            let status = unsafe { QueryContextAttributesW(&self.ctx, SECPKG_ATTR_SIZES, (&mut sizes as *mut SecPkgContext_Sizes).cast()) };
            if status != SEC_E_OK {
                return Err(sspi_err("QueryContextAttributes", status));
            }
            Ok(sizes)
        }
    }

    impl Drop for Sspi {
        fn drop(&mut self) {
            unsafe {
                if handle_set(&self.ctx) {
                    DeleteSecurityContext(&self.ctx);
                }
                FreeCredentialsHandle(&self.cred);
            }
        }
    }

    impl Security for Sspi {
        fn step(&mut self, input: Option<&[u8]>) -> Result<(Vec<u8>, bool), String> {
            let mut in_copy = input.map(<[u8]>::to_vec).unwrap_or_default();
            let mut in_buf = SecBuffer { cbBuffer: in_copy.len() as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: in_copy.as_mut_ptr().cast() };
            let in_desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 1, pBuffers: &mut in_buf };
            let mut out_buf = SecBuffer { cbBuffer: 0, BufferType: SECBUFFER_TOKEN, pvBuffer: null_mut() };
            let mut out_desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 1, pBuffers: &mut out_buf };
            let mut attrs = 0u32;
            let mut expiry = 0i64;
            let has_ctx = handle_set(&self.ctx);
            let ctx_ptr: *const SecHandle = if has_ctx { &self.ctx } else { null() };
            let mut new_ctx = SecHandle { dwLower: 0, dwUpper: 0 };
            let status = unsafe {
                if self.server {
                    AcceptSecurityContext(
                        &self.cred,
                        ctx_ptr,
                        if input.is_some() { &in_desc } else { null() },
                        ASC_REQ_MUTUAL_AUTH | ASC_REQ_CONFIDENTIALITY | ASC_REQ_ALLOCATE_MEMORY,
                        SECURITY_NATIVE_DREP,
                        &mut new_ctx,
                        &mut out_desc,
                        &mut attrs,
                        &mut expiry,
                    )
                } else {
                    InitializeSecurityContextW(
                        &self.cred,
                        ctx_ptr,
                        self.target.as_ptr(),
                        ISC_REQ_MUTUAL_AUTH | ISC_REQ_CONFIDENTIALITY | ISC_REQ_INTEGRITY | ISC_REQ_ALLOCATE_MEMORY,
                        0,
                        SECURITY_NATIVE_DREP,
                        if input.is_some() { &in_desc } else { null() },
                        0,
                        &mut new_ctx,
                        &mut out_desc,
                        &mut attrs,
                        &mut expiry,
                    )
                }
            };
            if !has_ctx && handle_set(&new_ctx) {
                self.ctx = new_ctx;
            }
            let token = if out_buf.pvBuffer.is_null() || out_buf.cbBuffer == 0 {
                Vec::new()
            } else {
                let t = unsafe { std::slice::from_raw_parts(out_buf.pvBuffer as *const u8, out_buf.cbBuffer as usize) }.to_vec();
                unsafe { FreeContextBuffer(out_buf.pvBuffer) };
                t
            };
            match status {
                SEC_E_OK => Ok((token, true)),
                SEC_I_CONTINUE_NEEDED => Ok((token, false)),
                other => Err(sspi_err(if self.server { "AcceptSecurityContext" } else { "InitializeSecurityContext" }, other)),
            }
        }

        /// `EncryptMessage` med en token- och en databuffert; resultatet är token följt av data
        /// (CredSSP:s format, som Windows egen klient och FreeRDP).
        fn encrypt(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
            let sizes = self.sizes()?;
            let mut token = vec![0u8; sizes.cbSecurityTrailer as usize];
            let mut body = data.to_vec();
            let mut bufs = [
                SecBuffer { cbBuffer: token.len() as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: token.as_mut_ptr().cast() },
                SecBuffer { cbBuffer: body.len() as u32, BufferType: SECBUFFER_DATA, pvBuffer: body.as_mut_ptr().cast() },
            ];
            let desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 2, pBuffers: bufs.as_mut_ptr() };
            let status = unsafe { EncryptMessage(&self.ctx, 0, &desc, 0) };
            if status != SEC_E_OK {
                return Err(sspi_err("EncryptMessage", status));
            }
            let mut out = token[..bufs[0].cbBuffer as usize].to_vec();
            out.extend_from_slice(&body[..bufs[1].cbBuffer as usize]);
            Ok(out)
        }

        /// `DecryptMessage`: först som ström (paketet hittar själv token och data), annars uppdelat
        /// efter `cbSecurityTrailer`.
        fn decrypt(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
            let mut stream = data.to_vec();
            let mut bufs = [
                SecBuffer { cbBuffer: stream.len() as u32, BufferType: SECBUFFER_STREAM, pvBuffer: stream.as_mut_ptr().cast() },
                SecBuffer { cbBuffer: 0, BufferType: SECBUFFER_DATA, pvBuffer: null_mut() },
            ];
            let desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 2, pBuffers: bufs.as_mut_ptr() };
            let mut qop = 0u32;
            if unsafe { DecryptMessage(&self.ctx, &desc, 0, &mut qop) } == SEC_E_OK && !bufs[1].pvBuffer.is_null() {
                return Ok(unsafe { std::slice::from_raw_parts(bufs[1].pvBuffer as *const u8, bufs[1].cbBuffer as usize) }.to_vec());
            }
            let trailer = self.sizes()?.cbSecurityTrailer as usize;
            if data.len() < trailer {
                return Err("CredSSP: för kort krypterat meddelande".into());
            }
            let mut token = data[..trailer].to_vec();
            let mut body = data[trailer..].to_vec();
            let mut bufs = [
                SecBuffer { cbBuffer: token.len() as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: token.as_mut_ptr().cast() },
                SecBuffer { cbBuffer: body.len() as u32, BufferType: SECBUFFER_DATA, pvBuffer: body.as_mut_ptr().cast() },
            ];
            let desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 2, pBuffers: bufs.as_mut_ptr() };
            let status = unsafe { DecryptMessage(&self.ctx, &desc, 0, &mut qop) };
            if status != SEC_E_OK {
                return Err(sspi_err("DecryptMessage", status));
            }
            Ok(body[..bufs[1].cbBuffer as usize].to_vec())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Testkontext utan kryptering: tokens räknas upp, "kryptering" vänder bytes.
    struct Fake {
        steps: usize,
    }
    impl Security for Fake {
        fn step(&mut self, input: Option<&[u8]>) -> Result<(Vec<u8>, bool), String> {
            self.steps += 1;
            let _ = input;
            Ok((vec![self.steps as u8; 4], self.steps >= 2))
        }
        fn encrypt(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
            Ok(data.iter().rev().copied().collect())
        }
        fn decrypt(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
            Ok(data.iter().rev().copied().collect())
        }
    }

    fn server_msg(version: u32, nego: Option<Vec<u8>>, pub_key_auth: Option<Vec<u8>>) -> Vec<u8> {
        let mut out = Vec::new();
        TsRequest { version, nego_tokens: nego, pub_key_auth, ..Default::default() }.encode_ts_request(&mut out).unwrap();
        out
    }

    #[test]
    fn binding_hash_matches_ms_cssp() {
        // SHA-256 över "CredSSP Client-To-Server Binding Hash\0" || nonce || nyckel, beräknad separat.
        let h = binding_hash(CLIENT_SERVER_MAGIC, &[0u8; 32], b"key");
        let mut all = CLIENT_SERVER_MAGIC.to_vec();
        all.extend_from_slice(&[0u8; 32]);
        all.extend_from_slice(b"key");
        assert_eq!(h, ring::digest::digest(&ring::digest::SHA256, &all).as_ref());
        assert_eq!(h.len(), 32);
    }

    /// Hela flödet med version 6: tokens, pubKeyAuth åt båda hållen och tomma TSPasswordCreds.
    #[test]
    fn credssp_flow_with_restricted_admin_credentials() {
        let pk = b"server-public-key".to_vec();
        let mut c = CredsspClient::new(Fake { steps: 0 }, pk.clone()).unwrap();
        let first = TsRequest::from_buffer(&c.start().unwrap()).unwrap();
        assert_eq!((first.version, first.nego_tokens.as_deref()), (6, Some(&[1u8; 4][..])));
        let Next::Send(second) = c.step(&server_msg(6, Some(vec![9; 4]), None)).unwrap() else { panic!() };
        let second = TsRequest::from_buffer(&second).unwrap();
        let nonce = second.client_nonce.unwrap();
        let pka: Vec<u8> = second.pub_key_auth.unwrap().into_iter().rev().collect();
        assert_eq!(pka, binding_hash(CLIENT_SERVER_MAGIC, &nonce, &pk), "klientens hash");
        // Fel hash från servern avbryter.
        let mut bad = CredsspClient { state: State::WaitPubKey, ..CredsspClient::new(Fake { steps: 2 }, pk.clone()).unwrap() };
        assert!(bad.step(&server_msg(6, None, Some(vec![1, 2, 3]))).unwrap_err().contains("mellanhand"));
        let server_hash: Vec<u8> = binding_hash(SERVER_CLIENT_MAGIC, &nonce, &pk).into_iter().rev().collect();
        let Next::Finish(last) = c.step(&server_msg(6, None, Some(server_hash))).unwrap() else { panic!() };
        let creds: Vec<u8> = TsRequest::from_buffer(&last).unwrap().auth_info.unwrap().into_iter().rev().collect();
        let parsed = ironrdp_connector::sspi::credssp::read_ts_credentials(creds.as_slice()).unwrap();
        let CredentialsBuffers::AuthIdentity(id) = parsed else { panic!() };
        assert!(id.user.is_empty() && id.domain.is_empty(), "Restricted Admin: tomma uppgifter");
    }

    /// Äldre servrar (version 2–4): nyckeln ekas, servern svarar med första byten + 1.
    #[test]
    fn credssp_legacy_public_key_echo() {
        let pk = vec![0x30, 0x82, 1, 2];
        let mut c = CredsspClient::new(Fake { steps: 1 }, pk.clone()).unwrap();
        let Next::Send(m) = c.step(&server_msg(3, Some(vec![1]), None)).unwrap() else { panic!() };
        let m = TsRequest::from_buffer(&m).unwrap();
        assert_eq!(m.client_nonce, None);
        assert_eq!(m.pub_key_auth.unwrap().into_iter().rev().collect::<Vec<_>>(), pk);
        let echo: Vec<u8> = [0x31, 0x82, 1, 2].iter().rev().copied().collect();
        assert!(matches!(c.step(&server_msg(3, None, Some(echo))).unwrap(), Next::Finish(_)));
    }

    #[test]
    fn restricted_admin_flag_in_connection_request() {
        // TPKT + X.224 CR + cookie + RDP_NEG_REQ (HYBRID | HYBRID_EX).
        let mut pdu = vec![3, 0, 0, 0x13, 0x0e, 0xe0, 0, 0, 0, 0, 0, 0x01, 0x00, 0x08, 0x00, 0x0b, 0x00, 0x00, 0x00];
        assert!(require_restricted_admin(&mut pdu));
        assert_eq!(pdu[12], 0x01);
        let mut short = vec![1, 2, 3];
        assert!(!require_restricted_admin(&mut short));
    }

    /// Hela CredSSP-utbytet med Windows egen SSPI och den inloggade användaren, klient och server på
    /// samma dator (Negotiate: Kerberos eller NTLM). Bekräftar att tokens, kryptering och
    /// dekryptering fungerar med Windows-kontot utan lösenord.
    #[cfg(windows)]
    #[test]
    fn credssp_with_windows_logon_against_local_sspi_server() {
        use super::windows::Sspi;
        let pk = b"0\x82\x01\x0a test public key".to_vec();
        let mut client = CredsspClient::new(Sspi::client("localhost").unwrap(), pk.clone()).unwrap();
        let mut server = Sspi::server().unwrap();
        let mut msg = client.start().unwrap();
        let mut nonce = None;
        for _ in 0..10 {
            let req = TsRequest::from_buffer(&msg).unwrap();
            nonce = req.client_nonce.or(nonce);
            if let Some(info) = req.auth_info {
                let creds = server.decrypt(&info).unwrap();
                let CredentialsBuffers::AuthIdentity(id) = ironrdp_connector::sspi::credssp::read_ts_credentials(creds.as_slice()).unwrap() else { panic!() };
                assert!(id.user.is_empty(), "inget användarnamn eller lösenord skickas");
                return;
            }
            let (token, _done) = match req.nego_tokens.as_deref() {
                Some(t) => server.step(Some(t)).unwrap(),
                None => (Vec::new(), true),
            };
            let reply = match req.pub_key_auth {
                Some(enc) => {
                    let n = nonce.expect("nonce");
                    assert_eq!(server.decrypt(&enc).unwrap(), binding_hash(CLIENT_SERVER_MAGIC, &n, &pk), "klientens hash dekrypteras av servern");
                    let back = server.encrypt(&binding_hash(SERVER_CLIENT_MAGIC, &n, &pk)).unwrap();
                    server_msg(6, Some(token).filter(|t| !t.is_empty()), Some(back))
                }
                None => server_msg(6, Some(token), None),
            };
            msg = match client.step(&reply).unwrap() {
                Next::Send(m) | Next::Finish(m) => m,
            };
        }
        panic!("CredSSP blev aldrig klart");
    }
}
