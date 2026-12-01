//! Säkerhetskontexter för inloggning med Windows-autentisering:
//!
//! - GSSAPI/Kerberos för SSH (`gssapi-with-mic`, RFC 4462) med
//!   leverantören "MS Kerberos": Windows SSPI (paketet Kerberos) med den inloggade användarens
//!   biljetter eller uttryckliga inloggningsuppgifter (`SEC_WINNT_AUTH_IDENTITY_W`).
//! - Den inbyggda Kerberos-klienten (Devolutions sspi-rs) för datorer utanför domänen: Windows
//!   SSPI hittar bara en KDC genom domänens DNS-poster eller maskinens Kerberos-inställningar
//!   (`ksetup`, kräver administratör), så med en uttrycklig KDC-adress används sspi-rs i stället.
//! - NTLM för Telnet (MS-TNAP) genom Windows SSPI (paketet NTLM).
//!
//! Kontexten stegas med tokens från servern ([`SecurityContext::step`]) och ger till sist en MIC
//! (RFC 4121 MIC-token för Kerberos) över SSH-sessionens inloggningsdata.

/// DER-kodat OID för Kerberos V5-mekanismen (1.2.840.113554.1.2.2, RFC 1964).
pub const KRB5_OID: &[u8] = &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x12, 0x01, 0x02, 0x02];

/// Uttryckliga inloggningsuppgifter (användare, domän/realm, lösenord).
#[derive(Clone)]
pub struct Credentials {
    pub user: String,
    pub domain: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Credentials({}\\{})", self.domain, self.user)
    }
}

impl Credentials {
    /// `DOMÄN\användare`, `användare@domän` (Kerberos-principal/UPN) eller bara `användare`.
    pub fn parse(name: &str, password: &str) -> Self {
        let (user, domain) = if let Some((d, u)) = name.split_once('\\') {
            (u, d)
        } else if let Some((u, d)) = name.rsplit_once('@') {
            (u, d)
        } else {
            (name, "")
        };
        Self { user: user.into(), domain: domain.into(), password: password.into() }
    }
}

/// Resultatet av ett steg i kontexten.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Skicka token och vänta på serverns svar.
    Continue(Vec<u8>),
    /// Kontexten är upprättad (med en sista token att skicka, om någon).
    Done(Option<Vec<u8>>),
}

pub trait SecurityContext: Send {
    /// Nästa steg: `None` första gången, sedan serverns token.
    fn step(&mut self, input: Option<&[u8]>) -> Result<Step, String>;
    /// MIC över `data` med den upprättade kontexten.
    fn mic(&mut self, data: &[u8]) -> Result<Vec<u8>, String>;
    /// Kontrollerar serverns (mottagarens) MIC över `data` (GSS-nyckelutbytet, RFC 4462 2.1).
    fn verify_mic(&mut self, data: &[u8], mic: &[u8]) -> Result<(), String>;
    /// Leverantören (för spårning och sessionsinformation).
    fn provider(&self) -> &'static str;
}

/// Sessionens SPN (`host@$(HOST)` med `$(HOST)`/`$(PORT)`) som Kerberos-tjänstnamn `host/värd[@REALM]`.
pub fn service_principal(spn: Option<&str>, host: &str, port: u16) -> String {
    let spn = spn.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("host@$(HOST)");
    let spn = spn.replace("$(HOST)", host).replace("$(PORT)", &port.to_string());
    if spn.contains('/') {
        spn
    } else {
        spn.replacen('@', "/", 1)
    }
}

// ---------------------------------------------------------------------------------------------
// Windows SSPI
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
pub mod windows {
    use super::{Credentials, SecurityContext, Step};
    use windows_sys::Win32::Foundation::{SEC_E_OK, SEC_I_COMPLETE_AND_CONTINUE, SEC_I_COMPLETE_NEEDED, SEC_I_CONTINUE_NEEDED};
    use windows_sys::Win32::Security::Authentication::Identity::{
        AcquireCredentialsHandleW, CompleteAuthToken, DeleteSecurityContext, FreeContextBuffer, FreeCredentialsHandle, ISC_REQ_ALLOCATE_MEMORY, ISC_REQ_CONNECTION, ISC_REQ_DELEGATE, ISC_REQ_INTEGRITY,
        ISC_REQ_MUTUAL_AUTH, InitializeSecurityContextW, MakeSignature, QueryContextAttributesW, VerifySignature, SECBUFFER_DATA, SECBUFFER_TOKEN, SECBUFFER_VERSION, SECPKG_ATTR_SIZES, SECPKG_CRED_OUTBOUND,
        SECURITY_NATIVE_DREP, SecBuffer, SecBufferDesc, SecPkgContext_Sizes,
    };
    use windows_sys::Win32::Security::Credentials::SecHandle;

    /// `SEC_WINNT_AUTH_IDENTITY_W` (sspi.h); egen definition så att inte hela RPC-modulen behövs.
    #[repr(C)]
    struct AuthIdentity {
        user: *const u16,
        user_length: u32,
        domain: *const u16,
        domain_length: u32,
        password: *const u16,
        password_length: u32,
        flags: u32,
    }
    const SEC_WINNT_AUTH_IDENTITY_UNICODE: u32 = 2;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// SSPI-felkoder med namn (de vanligaste vid inloggning).
    pub fn describe(status: i32) -> String {
        let name = match status as u32 {
            0x8009_0311 => "SEC_E_NO_AUTHORITY: ingen KDC/domänkontrollant kunde nås",
            0x8009_030C => "SEC_E_LOGON_DENIED: fel användarnamn eller lösenord",
            0x8009_030E => "SEC_E_NO_CREDENTIALS: inga inloggningsuppgifter",
            0x8009_0303 => "SEC_E_TARGET_UNKNOWN: okänd tjänst (SPN)",
            0x8009_0322 => "SEC_E_WRONG_PRINCIPAL: fel tjänstprincipal",
            0x8009_0308 => "SEC_E_INVALID_TOKEN: ogiltig token",
            0x8009_0305 => "SEC_E_SECPKG_NOT_FOUND: säkerhetspaketet saknas",
            0x8009_0302 => "SEC_E_UNSUPPORTED_FUNCTION",
            0x8009_0324 => "SEC_E_TIME_SKEW: klockorna skiljer sig för mycket",
            0x8009_0350 => "SEC_E_DOWNGRADE_DETECTED",
            _ => "",
        };
        if name.is_empty() { format!("SSPI-fel 0x{:08X}", status as u32) } else { format!("{name} (0x{:08X})", status as u32) }
    }

    /// En klientkontext i ett SSPI-paket (`Kerberos`, `NTLM`, `Negotiate`).
    pub struct SspiContext {
        package: &'static str,
        cred: SecHandle,
        ctx: SecHandle,
        has_ctx: bool,
        target: Vec<u16>,
        flags: u32,
        done: bool,
    }

    // Handtagen är bara tal som SSPI tolkar; kontexten används från en tråd i taget.
    unsafe impl Send for SspiContext {}

    impl SspiContext {
        /// `creds` = `None` använder den inloggade Windows-användaren.
        pub fn new(package: &'static str, target: &str, creds: Option<&Credentials>, flags: u32) -> Result<Self, String> {
            let pkg = wide(package);
            let mut cred = SecHandle::default();
            let mut expiry = 0i64;
            let (user, domain, password) = match creds {
                Some(c) => (wide(&c.user), wide(&c.domain), wide(&c.password)),
                None => (Vec::new(), Vec::new(), Vec::new()),
            };
            let identity = AuthIdentity {
                user: user.as_ptr(),
                user_length: user.len().saturating_sub(1) as u32,
                domain: domain.as_ptr(),
                domain_length: domain.len().saturating_sub(1) as u32,
                password: password.as_ptr(),
                password_length: password.len().saturating_sub(1) as u32,
                flags: SEC_WINNT_AUTH_IDENTITY_UNICODE,
            };
            let auth = if creds.is_some() { &identity as *const AuthIdentity as *const core::ffi::c_void } else { std::ptr::null() };
            // SAFETY: alla pekare lever till efter anropet; `cred` skrivs av SSPI.
            let status = unsafe { AcquireCredentialsHandleW(std::ptr::null(), pkg.as_ptr(), SECPKG_CRED_OUTBOUND, std::ptr::null(), auth, None, std::ptr::null(), &mut cred, &mut expiry) };
            if status != SEC_E_OK {
                return Err(format!("{package}: AcquireCredentialsHandle: {}", describe(status)));
            }
            Ok(Self { package, cred, ctx: SecHandle::default(), has_ctx: false, target: wide(target), flags, done: false })
        }

        /// Kerberos för SSH: ömsesidig autentisering och integritet (för MIC:en), delegering på begäran.
        pub fn kerberos(target: &str, creds: Option<&Credentials>, delegate: bool) -> Result<Self, String> {
            Self::new("Kerberos", target, creds, ISC_REQ_MUTUAL_AUTH | ISC_REQ_INTEGRITY | if delegate { ISC_REQ_DELEGATE } else { 0 })
        }

        /// NTLM (MS-TNAP): anslutningsorienterat.
        pub fn ntlm(target: &str, creds: Option<&Credentials>) -> Result<Self, String> {
            Self::new("NTLM", target, creds, ISC_REQ_CONNECTION)
        }
    }

    impl SecurityContext for SspiContext {
        fn step(&mut self, input: Option<&[u8]>) -> Result<Step, String> {
            if self.done {
                return Err(format!("{}: kontexten är redan upprättad", self.package));
            }
            let mut in_buf = SecBuffer { cbBuffer: input.map_or(0, |i| i.len() as u32), BufferType: SECBUFFER_TOKEN, pvBuffer: input.map_or(std::ptr::null_mut(), |i| i.as_ptr() as *mut _) };
            let in_desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 1, pBuffers: &mut in_buf };
            let mut out_buf = SecBuffer { cbBuffer: 0, BufferType: SECBUFFER_TOKEN, pvBuffer: std::ptr::null_mut() };
            let mut out_desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 1, pBuffers: &mut out_buf };
            let mut attrs = 0u32;
            let mut expiry = 0i64;
            let mut new_ctx = SecHandle::default();
            let target = if self.target.len() > 1 { self.target.as_ptr() } else { std::ptr::null() };
            let ctx: *mut SecHandle = &mut self.ctx;
            // SAFETY: buffertarna lever under anropet; utdata allokeras av SSPI (ISC_REQ_ALLOCATE_MEMORY).
            let status = unsafe {
                InitializeSecurityContextW(
                    &self.cred,
                    if self.has_ctx { ctx as *const SecHandle } else { std::ptr::null() },
                    target,
                    self.flags | ISC_REQ_ALLOCATE_MEMORY,
                    0,
                    SECURITY_NATIVE_DREP,
                    if input.is_some() { &in_desc } else { std::ptr::null() },
                    0,
                    if self.has_ctx { ctx } else { &mut new_ctx },
                    &mut out_desc,
                    &mut attrs,
                    &mut expiry,
                )
            };
            if !self.has_ctx && (status == SEC_E_OK || status == SEC_I_CONTINUE_NEEDED || status == SEC_I_COMPLETE_NEEDED || status == SEC_I_COMPLETE_AND_CONTINUE) {
                self.ctx = new_ctx;
                self.has_ctx = true;
            }
            let token = if out_buf.pvBuffer.is_null() || out_buf.cbBuffer == 0 {
                Vec::new()
            } else {
                // SAFETY: SSPI gav en buffert med `cbBuffer` byte som frigörs här.
                let t = unsafe { std::slice::from_raw_parts(out_buf.pvBuffer as *const u8, out_buf.cbBuffer as usize).to_vec() };
                unsafe { FreeContextBuffer(out_buf.pvBuffer) };
                t
            };
            if status == SEC_I_COMPLETE_NEEDED || status == SEC_I_COMPLETE_AND_CONTINUE {
                // SAFETY: kontexten finns; utbufferten pekar inte längre på frigjort minne (ingen läsning).
                let mut b = SecBuffer { cbBuffer: token.len() as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: token.as_ptr() as *mut _ };
                let d = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 1, pBuffers: &mut b };
                let s = unsafe { CompleteAuthToken(&self.ctx, &d) };
                if s != SEC_E_OK {
                    return Err(format!("{}: CompleteAuthToken: {}", self.package, describe(s)));
                }
            }
            match status {
                SEC_I_CONTINUE_NEEDED | SEC_I_COMPLETE_AND_CONTINUE => Ok(Step::Continue(token)),
                SEC_E_OK | SEC_I_COMPLETE_NEEDED => {
                    self.done = true;
                    Ok(Step::Done((!token.is_empty()).then_some(token)))
                }
                other => Err(format!("{}: InitializeSecurityContext: {}", self.package, describe(other))),
            }
        }

        fn mic(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
            let mut sizes = SecPkgContext_Sizes::default();
            // SAFETY: kontexten är upprättad; `sizes` skrivs av SSPI.
            let s = unsafe { QueryContextAttributesW(&self.ctx, SECPKG_ATTR_SIZES, &mut sizes as *mut _ as *mut _) };
            if s != SEC_E_OK {
                return Err(format!("{}: QueryContextAttributes: {}", self.package, describe(s)));
            }
            let mut msg = data.to_vec();
            let mut sig = vec![0u8; sizes.cbMaxSignature as usize];
            let mut bufs = [
                SecBuffer { cbBuffer: msg.len() as u32, BufferType: SECBUFFER_DATA, pvBuffer: msg.as_mut_ptr() as *mut _ },
                SecBuffer { cbBuffer: sig.len() as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: sig.as_mut_ptr() as *mut _ },
            ];
            let desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 2, pBuffers: bufs.as_mut_ptr() };
            // SAFETY: buffertarna lever under anropet; SSPI skriver signaturen i den andra.
            let s = unsafe { MakeSignature(&self.ctx, 0, &desc, 0) };
            if s != SEC_E_OK {
                return Err(format!("{}: MakeSignature: {}", self.package, describe(s)));
            }
            sig.truncate(bufs[1].cbBuffer as usize);
            Ok(sig)
        }

        fn verify_mic(&mut self, data: &[u8], mic: &[u8]) -> Result<(), String> {
            let mut msg = data.to_vec();
            let mut sig = mic.to_vec();
            let mut bufs = [
                SecBuffer { cbBuffer: msg.len() as u32, BufferType: SECBUFFER_DATA, pvBuffer: msg.as_mut_ptr() as *mut _ },
                SecBuffer { cbBuffer: sig.len() as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: sig.as_mut_ptr() as *mut _ },
            ];
            let desc = SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: 2, pBuffers: bufs.as_mut_ptr() };
            let mut qop = 0u32;
            // SAFETY: buffertarna lever under anropet.
            let s = unsafe { VerifySignature(&self.ctx, &desc, 0, &mut qop) };
            if s != SEC_E_OK {
                return Err(format!("{}: VerifySignature: {}", self.package, describe(s)));
            }
            Ok(())
        }

        fn provider(&self) -> &'static str {
            match self.package {
                "Kerberos" => "Windows SSPI (Kerberos)",
                "NTLM" => "Windows SSPI (NTLM)",
                _ => "Windows SSPI",
            }
        }
    }

    impl Drop for SspiContext {
        fn drop(&mut self) {
            // SAFETY: handtagen skapades av SSPI och frigörs en gång.
            unsafe {
                if self.has_ctx {
                    DeleteSecurityContext(&self.ctx);
                }
                FreeCredentialsHandle(&self.cred);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Inbyggd Kerberos-klient (sspi-rs) med uttrycklig KDC
// ---------------------------------------------------------------------------------------------

/// KDC-anrop för sspi-rs: Kerberos över TCP/UDP (RFC 4120 7.2) med tidsgräns. Kerberos-meddelandet
/// från sspi-rs har redan TCP-längdprefixet; svaret ges tillbaka med prefix.
struct KdcClient;

impl sspi::network_client::NetworkClient for KdcClient {
    fn send(&self, request: &sspi::NetworkRequest) -> sspi::Result<Vec<u8>> {
        use std::io::{Read, Write};
        use std::net::ToSocketAddrs;
        let err = |m: String| sspi::Error::new(sspi::ErrorKind::NoAuthenticatingAuthority, m);
        let host = request.url.host_str().unwrap_or_default().trim_start_matches('[').trim_end_matches(']').to_string();
        let port = request.url.port().unwrap_or(88);
        let addrs: Vec<_> = (host.as_str(), port).to_socket_addrs().map_err(|e| err(format!("KDC {host}:{port}: {e}")))?.collect();
        let timeout = std::time::Duration::from_secs(5);
        match request.protocol {
            sspi::NetworkProtocol::Tcp => {
                let mut last = err(format!("KDC {host}:{port}: ingen adress"));
                for addr in addrs {
                    match std::net::TcpStream::connect_timeout(&addr, timeout) {
                        Ok(mut s) => {
                            s.set_read_timeout(Some(timeout)).ok();
                            s.write_all(&request.data).map_err(|e| err(format!("KDC {addr}: {e}")))?;
                            let mut len = [0u8; 4];
                            s.read_exact(&mut len).map_err(|e| err(format!("KDC {addr}: {e}")))?;
                            let n = u32::from_be_bytes(len) as usize;
                            if n > 1 << 20 {
                                return Err(err(format!("KDC {addr}: för stort svar ({n} byte)")));
                            }
                            let mut buf = vec![0u8; n + 4];
                            buf[..4].copy_from_slice(&len);
                            s.read_exact(&mut buf[4..]).map_err(|e| err(format!("KDC {addr}: {e}")))?;
                            return Ok(buf);
                        }
                        Err(e) => last = err(format!("KDC {addr}: {e}")),
                    }
                }
                Err(last)
            }
            sspi::NetworkProtocol::Udp => {
                let addr = addrs.first().ok_or_else(|| err(format!("KDC {host}:{port}: ingen adress")))?;
                let bind = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
                let sock = std::net::UdpSocket::bind(bind).map_err(|e| err(e.to_string()))?;
                sock.set_read_timeout(Some(timeout)).ok();
                // sspi-rs har redan tagit bort längdprefixet för UDP.
                sock.send_to(&request.data, addr).map_err(|e| err(format!("KDC {addr}: {e}")))?;
                let mut buf = vec![0u8; 65536];
                let n = sock.recv(&mut buf).map_err(|e| err(format!("KDC {addr}: {e}")))?;
                let mut out = (n as u32).to_be_bytes().to_vec();
                out.extend_from_slice(&buf[..n]);
                Ok(out)
            }
            other => Err(sspi::Error::new(sspi::ErrorKind::UnsupportedFunction, format!("KDC över {other:?} stöds inte (använd tcp:// eller udp://)"))),
        }
    }
}

/// Kerberos med sspi-rs: AS-utbyte (lösenord) och TGS-utbyte direkt mot den angivna KDC:n, AP-REQ
/// med ömsesidig autentisering. MIC:en (RFC 4121 4.2.6.1) räknas här med undernyckeln från AP-REP
/// eftersom sspi-rs inte exponerar GSS_GetMIC.
pub struct BuiltinKerberos {
    krb: sspi::Kerberos,
    cred: Option<sspi::CredentialsBuffers>,
    target: String,
    done: bool,
    /// Delegering: vidarebefordrad TGT i KRB-CRED (vendrad sspi-rs, `client/forward.rs`).
    delegate: bool,
}

impl BuiltinKerberos {
    /// `principal` = `användare@REALM`; `kdc` = `värd[:port]` eller URL.
    pub fn new(kdc: &str, principal: &str, password: &str, target: &str, delegate: bool) -> Result<Self, String> {
        use sspi::Sspi;
        let (user, realm) = principal.rsplit_once('@').ok_or_else(|| format!("Kerberos-principalen {principal:?} saknar realm (användare@REALM)"))?;
        let principal = format!("{user}@{}", realm.to_ascii_uppercase());
        let computer = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "REMOTISH".into());
        let config = sspi::KerberosConfig::new(kdc.trim(), computer);
        if config.kdc_url.is_none() {
            return Err(format!("Ogiltig KDC-adress {kdc:?}"));
        }
        let mut krb = sspi::Kerberos::new_client_from_config(config).map_err(|e| format!("Kerberos: {e}"))?;
        let identity = sspi::AuthIdentity { username: sspi::Username::parse(&principal).map_err(|e| format!("Kerberos-principalen {principal:?}: {e}"))?, password: password.to_string().into() };
        let cred = krb
            .acquire_credentials_handle()
            .with_credential_use(sspi::CredentialUse::Outbound)
            .with_auth_data(&identity.into())
            .execute(&mut krb)
            .map_err(|e| format!("Kerberos: {e}"))?
            .credentials_handle;
        Ok(Self { krb, cred, target: target.to_string(), done: false, delegate })
    }
}

impl SecurityContext for BuiltinKerberos {
    fn step(&mut self, input: Option<&[u8]>) -> Result<Step, String> {
        use sspi::{Sspi, SspiImpl};
        let mut inbuf = vec![sspi::SecurityBuffer::new(input.unwrap_or_default().to_vec(), sspi::BufferType::Token)];
        let mut outbuf = vec![sspi::SecurityBuffer::new(Vec::new(), sspi::BufferType::Token)];
        let mut builder = self
            .krb
            .initialize_security_context()
            .with_credentials_handle(&mut self.cred)
            .with_context_requirements(
                sspi::ClientRequestFlags::MUTUAL_AUTH | sspi::ClientRequestFlags::INTEGRITY | if self.delegate { sspi::ClientRequestFlags::DELEGATE } else { sspi::ClientRequestFlags::empty() },
            )
            .with_target_data_representation(sspi::DataRepresentation::Native)
            .with_target_name(&self.target)
            .with_input(&mut inbuf)
            .with_output(&mut outbuf);
        let result = self
            .krb
            .initialize_security_context_impl(&mut builder)
            .map_err(|e| format!("Kerberos: {e}"))?
            .resolve_with_client(&KdcClient)
            .map_err(|e| format!("Kerberos: {e}"))?;
        let token = std::mem::take(&mut outbuf[0].buffer);
        match result.status {
            sspi::SecurityStatus::ContinueNeeded => Ok(Step::Continue(token)),
            sspi::SecurityStatus::Ok => {
                self.done = true;
                Ok(Step::Done((!token.is_empty()).then_some(token)))
            }
            other => Err(format!("Kerberos: oväntat svar {other:?}")),
        }
    }

    fn mic(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        let (key, aes) = self.mic_key()?;
        let key: &[u8] = key.as_ref();
        // Initiatorns MIC-token med AcceptorSubkey (undernyckeln kommer från AP-REP). Ordnings- och
        // återspelningskontroll begärs inte, så sekvensnumret kontrolleras inte av mottagaren.
        let mut token = picky_krb::gss_api::MicToken::with_initiator_flags().with_seq_number(0);
        let mut payload = data.to_vec();
        payload.extend_from_slice(&token.header());
        let checksum = picky_krb::crypto::aes::checksum_sha_aes(key, picky_krb::constants::key_usages::INITIATOR_SIGN, &payload, &aes).map_err(|e| format!("Kerberos MIC: {e}"))?;
        token.set_checksum(checksum);
        let mut out = Vec::new();
        token.encode(&mut out).map_err(|e| format!("Kerberos MIC: {e}"))?;
        Ok(out)
    }

    fn verify_mic(&mut self, data: &[u8], mic: &[u8]) -> Result<(), String> {
        let (key, aes) = self.mic_key()?;
        let token = picky_krb::gss_api::MicToken::decode(mic).map_err(|e| format!("Kerberos MIC: {e}"))?;
        // Mottagarens token: SentByAcceptor (0x01); checksumman över data och tokenhuvudet (RFC 4121 4.2.6.1).
        if token.flags & 0x01 == 0 {
            return Err("Kerberos MIC: token kommer inte från servern".into());
        }
        let mut payload = data.to_vec();
        payload.extend_from_slice(&token.header());
        let expected = picky_krb::crypto::aes::checksum_sha_aes(key.as_ref(), picky_krb::constants::key_usages::ACCEPTOR_SIGN, &payload, &aes).map_err(|e| format!("Kerberos MIC: {e}"))?;
        if expected != token.checksum {
            return Err("Kerberos MIC: serverns MIC stämmer inte".into());
        }
        Ok(())
    }

    fn provider(&self) -> &'static str {
        "inbyggd Kerberos (sspi-rs)"
    }
}

impl BuiltinKerberos {
    /// Undernyckeln från AP-REP (eller sessionsnyckeln) och dess AES-storlek.
    fn mic_key(&self) -> Result<(sspi::Secret<Vec<u8>>, picky_krb::crypto::aes::AesSize), String> {
        use sspi::Sspi;
        if !self.done {
            return Err("Kerberos: kontexten är inte upprättad".into());
        }
        let key = self.krb.query_context_session_key().map_err(|e| format!("Kerberos: {e}"))?.session_key;
        let aes = match key.as_ref().len() {
            16 => picky_krb::crypto::aes::AesSize::Aes128,
            32 => picky_krb::crypto::aes::AesSize::Aes256,
            n => return Err(format!("Kerberos: MIC stöds bara med AES-nycklar (nyckeln har {n} byte)")),
        };
        Ok((key, aes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spn_from_template_form() {
        assert_eq!(service_principal(None, "srv.example.com", 22), "host/srv.example.com");
        assert_eq!(service_principal(Some("host@$(HOST)@EXAMPLE.COM"), "srv", 22), "host/srv@EXAMPLE.COM");
        assert_eq!(service_principal(Some("HTTP/$(HOST):$(PORT)"), "srv", 2222), "HTTP/srv:2222");
        assert_eq!(service_principal(Some("  "), "a", 22), "host/a");
    }

    #[test]
    fn credentials_forms() {
        let c = Credentials::parse("DOM\\anna", "pw");
        assert_eq!((c.user.as_str(), c.domain.as_str()), ("anna", "DOM"));
        let c = Credentials::parse("anna@REALM.LOCAL", "pw");
        assert_eq!((c.user.as_str(), c.domain.as_str()), ("anna", "REALM.LOCAL"));
        let c = Credentials::parse("anna", "pw");
        assert_eq!((c.user.as_str(), c.domain.as_str()), ("anna", ""));
        assert!(!format!("{c:?}").contains("pw"));
    }
}
