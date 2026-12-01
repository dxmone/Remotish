//! Telnet (RFC 854) med de förhandlingar en terminalklient behöver: ECHO, SUPPRESS-GO-AHEAD,
//! TERMINAL-TYPE (RFC 1091) och NAWS-fönsterstorlek (RFC 1073). `Raw` använder samma
//! transport utan Telnet-tolkning och `TelnetTls` ("Telnet/TLS") samma Telnet över TLS.
//! Med spårning på skrivs förhandlingarna ut som `RCVD DO TTYPE` m.fl.
//! NTLM-inloggning: AUTHENTICATION (RFC 2941) med typen NTLM enligt MS-TNAP,
//! där NTLM-meddelandena kommer från Windows SSPI.

use crate::{ConnectParams, Counting, Prompt, PromptAnswer, SessionCommand, SessionEvent, SessionIo};
use remotish_core::Protocol;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const IAC: u8 = 255;
pub const DONT: u8 = 254;
pub const DO: u8 = 253;
pub const WONT: u8 = 252;
pub const WILL: u8 = 251;
pub const SB: u8 = 250;
pub const SE: u8 = 240;
pub const OPT_ECHO: u8 = 1;
pub const OPT_SGA: u8 = 3;
pub const OPT_TTYPE: u8 = 24;
pub const OPT_NAWS: u8 = 31;
pub const OPT_LFLOW: u8 = 33;
pub const OPT_AUTHENTICATION: u8 = 37;
/// AUTHENTICATION-kommandon (RFC 2941 2).
pub const AUTH_IS: u8 = 0;
pub const AUTH_SEND: u8 = 1;
pub const AUTH_REPLY: u8 = 2;
/// Autentiseringstypen NTLM (MS-TNAP 2.2.1) och typen NULL (ingen autentisering).
pub const AUTH_TYPE_NULL: u8 = 0;
pub const AUTH_TYPE_NTLM: u8 = 15;
/// NTLM_CommandCode (MS-TNAP 2.2.2).
pub const NTLM_NEGOTIATE: u8 = 0;
pub const NTLM_CHALLENGE: u8 = 1;
pub const NTLM_AUTHENTICATE: u8 = 2;
pub const NTLM_ACCEPT: u8 = 3;
pub const NTLM_REJECT: u8 = 4;
/// NTLM_BufferType: SECBUFFER_TOKEN (MS-TNAP 2.2.2).
const NTLM_BUFFER_TOKEN: u32 = 2;
/// LFLOW-kommandon (RFC 1372).
pub const LFLOW_OFF: u8 = 0;
pub const LFLOW_ON: u8 = 1;
pub const LFLOW_RESTART_ANY: u8 = 2;
pub const LFLOW_RESTART_XON: u8 = 3;
const XON: u8 = 0x11;
const XOFF: u8 = 0x13;

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Data,
    Iac,
    Command(u8),
    Sub,
    SubIac,
}

/// Tolkar Telnet-strömmen och skapar svar på förhandlingar.
pub struct TelnetCodec {
    state: State,
    sub: Vec<u8>,
    terminal_type: String,
    naws_enabled: bool,
    size: (u16, u16),
    /// Förhandlingar för spårningen (`RCVD …`/`SENT …`); samlas bara när `tracing` är på.
    pub tracing: bool,
    pub trace: Vec<String>,
    /// "Will LFLOW": svara WILL på DO LFLOW.
    pub will_lflow: bool,
    /// Servern har slagit på lokal flödeskontroll (LFLOW ON): ^S/^Q hanteras här och skickas inte.
    pub lflow: bool,
    /// RESTART-ANY: vilken tangent som helst startar utskriften igen (annars bara ^Q).
    pub restart_any: bool,
    /// Utskriften är stoppad med ^S.
    pub paused: bool,
    /// NTLM-inloggning: svara WILL på DO AUTHENTICATION och logga in med NTLM.
    pub ntlm: bool,
    /// Uttryckliga inloggningsuppgifter för NTLM (sessionens användare och lösenord); `None` = den
    /// inloggade Windows-användaren.
    pub ntlm_credentials: Option<crate::gss::Credentials>,
    /// Pågående NTLM-kontext (mellan NEGOTIATE och AUTHENTICATE).
    ntlm_context: Option<Box<dyn crate::gss::SecurityContext>>,
    /// Statusmeddelanden om inloggningen (visas i sessionen).
    pub status: Vec<String>,
    /// Serverns besked: `Some(true)` = NTLM_ACCEPT, `Some(false)` = NTLM_REJECT.
    pub ntlm_result: Option<bool>,
}

/// Namn på Telnet-kommandon i spårningen.
pub fn command_name(c: u8) -> String {
    match c {
        DO => "DO".into(),
        DONT => "DONT".into(),
        WILL => "WILL".into(),
        WONT => "WONT".into(),
        _ => c.to_string(),
    }
}

/// Namn på Telnet-alternativ i spårningen.
pub fn option_name(o: u8) -> String {
    match o {
        0 => "BINARY".into(),
        OPT_ECHO => "ECHO".into(),
        OPT_SGA => "SGA".into(),
        5 => "STATUS".into(),
        6 => "TIMING-MARK".into(),
        OPT_TTYPE => "TTYPE".into(),
        OPT_NAWS => "NAWS".into(),
        32 => "TSPEED".into(),
        33 => "LFLOW".into(),
        34 => "LINEMODE".into(),
        35 => "XDISPLOC".into(),
        36 => "OLD-ENVIRON".into(),
        37 => "AUTHENTICATION".into(),
        38 => "ENCRYPT".into(),
        39 => "NEW-ENVIRON".into(),
        other => other.to_string(),
    }
}

impl TelnetCodec {
    pub fn new(terminal_type: &str, cols: u16, rows: u16) -> Self {
        Self {
            state: State::Data,
            sub: Vec::new(),
            terminal_type: terminal_type.to_ascii_uppercase(),
            naws_enabled: false,
            size: (cols, rows),
            tracing: false,
            trace: Vec::new(),
            will_lflow: true,
            lflow: false,
            restart_any: false,
            paused: false,
            ntlm: false,
            ntlm_credentials: None,
            ntlm_context: None,
            status: Vec::new(),
            ntlm_result: None,
        }
    }

    /// Tar emot rådata. Returnerar (terminaldata, svar att skicka till servern).
    pub fn decode(&mut self, input: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut data = Vec::with_capacity(input.len());
        let mut reply = Vec::new();
        for &b in input {
            self.state = match self.state {
                State::Data if b == IAC => State::Iac,
                State::Data => {
                    data.push(b);
                    State::Data
                }
                State::Iac => match b {
                    IAC => {
                        data.push(IAC);
                        State::Data
                    }
                    DO | DONT | WILL | WONT => State::Command(b),
                    SB => {
                        self.sub.clear();
                        State::Sub
                    }
                    _ => State::Data, // NOP, GA m.fl. ignoreras
                },
                State::Command(cmd) => {
                    self.negotiate(cmd, b, &mut reply);
                    State::Data
                }
                State::Sub if b == IAC => State::SubIac,
                State::Sub => {
                    self.sub.push(b);
                    State::Sub
                }
                State::SubIac if b == SE => {
                    self.subnegotiation(&mut reply);
                    State::Data
                }
                State::SubIac => {
                    self.sub.push(b);
                    State::Sub
                }
            };
        }
        (data, reply)
    }

    fn negotiate(&mut self, cmd: u8, opt: u8, reply: &mut Vec<u8>) {
        let start = reply.len();
        if self.tracing {
            self.trace.push(format!("RCVD {} {}", command_name(cmd), option_name(opt)));
        }
        self.negotiate_inner(cmd, opt, reply);
        if self.tracing {
            let mut i = start;
            while i < reply.len() {
                if reply[i] == IAC && i + 2 < reply.len() && matches!(reply[i + 1], DO | DONT | WILL | WONT) {
                    self.trace.push(format!("SENT {} {}", command_name(reply[i + 1]), option_name(reply[i + 2])));
                    i += 3;
                } else if reply[i] == IAC && reply.get(i + 1) == Some(&SB) {
                    let end = reply[i..].windows(2).position(|w| w == [IAC, SE]).map(|p| i + p + 2).unwrap_or(reply.len());
                    self.trace.push(format!("SENT SB {} …", option_name(reply.get(i + 2).copied().unwrap_or(0))));
                    i = end;
                } else {
                    i += 1;
                }
            }
        }
    }

    fn negotiate_inner(&mut self, cmd: u8, opt: u8, reply: &mut Vec<u8>) {
        match cmd {
            DO => match opt {
                OPT_TTYPE => reply.extend([IAC, WILL, opt]),
                OPT_NAWS => {
                    reply.extend([IAC, WILL, opt]);
                    self.naws_enabled = true;
                    reply.extend(self.naws());
                }
                OPT_SGA => reply.extend([IAC, WILL, opt]),
                OPT_LFLOW if self.will_lflow => reply.extend([IAC, WILL, opt]),
                OPT_AUTHENTICATION if self.ntlm => reply.extend([IAC, WILL, opt]),
                _ => reply.extend([IAC, WONT, opt]),
            },
            WILL => match opt {
                OPT_ECHO | OPT_SGA => reply.extend([IAC, DO, opt]),
                _ => reply.extend([IAC, DONT, opt]),
            },
            DONT => {
                if opt == OPT_NAWS {
                    self.naws_enabled = false;
                }
                reply.extend([IAC, WONT, opt]);
            }
            WONT => reply.extend([IAC, DONT, opt]),
            _ => {}
        }
    }

    fn subnegotiation(&mut self, reply: &mut Vec<u8>) {
        if self.sub.first() == Some(&OPT_AUTHENTICATION) && self.ntlm {
            self.authentication(reply);
            return;
        }
        if self.sub.first() == Some(&OPT_LFLOW) && self.will_lflow {
            let cmd = self.sub.get(1).copied().unwrap_or(LFLOW_OFF);
            match cmd {
                LFLOW_ON => self.lflow = true,
                LFLOW_OFF => {
                    self.lflow = false;
                    self.paused = false;
                }
                LFLOW_RESTART_ANY => self.restart_any = true,
                LFLOW_RESTART_XON => self.restart_any = false,
                _ => {}
            }
            if self.tracing {
                let name = ["OFF", "ON", "RESTART-ANY", "RESTART-XON"].get(cmd as usize).copied().unwrap_or("?");
                self.trace.push(format!("RCVD SB LFLOW {name}"));
            }
            return;
        }
        // TERMINAL-TYPE SEND (1) → IS (0) "XTERM"
        if self.sub.first() == Some(&OPT_TTYPE) && self.sub.get(1) == Some(&1) {
            if self.tracing {
                self.trace.push("RCVD SB TTYPE SEND".into());
                self.trace.push(format!("SENT SB TTYPE IS {}", self.terminal_type));
            }
            reply.extend([IAC, SB, OPT_TTYPE, 0]);
            reply.extend(self.terminal_type.as_bytes());
            reply.extend([IAC, SE]);
        }
    }

    /// AUTHENTICATION-underförhandling (RFC 2941) med NTLM enligt MS-TNAP:
    /// SEND (med NTLM i listan) → IS NTLM NTLM_NEGOTIATE, REPLY NTLM_CHALLENGE → IS NTLM_AUTHENTICATE,
    /// REPLY NTLM_ACCEPT/NTLM_REJECT avslutar. Utan NTLM i SEND-listan svarar klienten IS NULL.
    fn authentication(&mut self, reply: &mut Vec<u8>) {
        let sub = std::mem::take(&mut self.sub);
        match sub.get(1).copied() {
            Some(AUTH_SEND) => {
                let pairs: Vec<(u8, u8)> = sub[2..].as_chunks::<2>().0.iter().map(|&[t, m]| (t, m)).collect();
                if self.tracing {
                    let names: Vec<String> = pairs.iter().map(|(t, m)| format!("{} {m}", auth_type_name(*t))).collect();
                    self.trace.push(format!("RCVD SB AUTHENTICATION SEND {}", names.join(" ")));
                }
                if !pairs.iter().any(|(t, _)| *t == AUTH_TYPE_NTLM) {
                    self.send_auth(reply, &[AUTH_TYPE_NULL, 0], "IS NULL");
                    return;
                }
                match self.ntlm_start() {
                    Ok(token) => self.send_ntlm(reply, NTLM_NEGOTIATE, &token),
                    Err(e) => {
                        self.status.push(format!("NTLM-inloggningen kunde inte starta: {e}"));
                        self.send_auth(reply, &[AUTH_TYPE_NULL, 0], "IS NULL");
                    }
                }
            }
            Some(AUTH_REPLY) if sub.get(2) == Some(&AUTH_TYPE_NTLM) => {
                let code = sub.get(4).copied();
                match code {
                    Some(NTLM_CHALLENGE) => {
                        if self.tracing {
                            self.trace.push("RCVD SB AUTHENTICATION REPLY NTLM NTLM_CHALLENGE".into());
                        }
                        let data = ntlm_data(&sub[5..]);
                        let step = match (data, self.ntlm_context.as_mut()) {
                            (Some(d), Some(ctx)) => ctx.step(Some(d)),
                            (None, _) => Err("felaktig NTLM_DATA i NTLM_CHALLENGE".into()),
                            (_, None) => Err("NTLM_CHALLENGE utan NTLM_NEGOTIATE".into()),
                        };
                        match step {
                            Ok(crate::gss::Step::Continue(t) | crate::gss::Step::Done(Some(t))) => self.send_ntlm(reply, NTLM_AUTHENTICATE, &t),
                            Ok(crate::gss::Step::Done(None)) => self.status.push("NTLM: SSPI gav inget AUTHENTICATE-meddelande".into()),
                            Err(e) => self.status.push(format!("NTLM: {e}")),
                        }
                    }
                    Some(NTLM_ACCEPT) => {
                        if self.tracing {
                            self.trace.push("RCVD SB AUTHENTICATION REPLY NTLM NTLM_ACCEPT".into());
                        }
                        self.ntlm_context = None;
                        self.ntlm_result = Some(true);
                        self.status.push("NTLM-inloggningen godtogs av servern".into());
                    }
                    Some(NTLM_REJECT) => {
                        if self.tracing {
                            self.trace.push("RCVD SB AUTHENTICATION REPLY NTLM NTLM_REJECT".into());
                        }
                        self.ntlm_context = None;
                        self.ntlm_result = Some(false);
                        self.status.push("NTLM-inloggningen nekades av servern".into());
                    }
                    other => {
                        if self.tracing {
                            self.trace.push(format!("RCVD SB AUTHENTICATION REPLY NTLM {other:?} (okänt)"));
                        }
                    }
                }
            }
            _ => {
                if self.tracing {
                    self.trace.push("RCVD SB AUTHENTICATION … (ignoreras)".into());
                }
            }
        }
    }

    /// Ny NTLM-kontext i Windows SSPI och dess NEGOTIATE_MESSAGE.
    fn ntlm_start(&mut self) -> Result<Vec<u8>, String> {
        #[cfg(windows)]
        {
            let mut ctx = crate::gss::windows::SspiContext::ntlm("", self.ntlm_credentials.as_ref())?;
            let token = match crate::gss::SecurityContext::step(&mut ctx, None)? {
                crate::gss::Step::Continue(t) | crate::gss::Step::Done(Some(t)) => t,
                crate::gss::Step::Done(None) => return Err("SSPI gav inget NEGOTIATE-meddelande".into()),
            };
            self.ntlm_context = Some(Box::new(ctx));
            Ok(token)
        }
        #[cfg(not(windows))]
        {
            Err("NTLM genom SSPI finns bara på Windows".into())
        }
    }

    /// `IAC SB AUTHENTICATION IS <data> IAC SE` med IAC dubblerade i datat.
    fn send_auth(&mut self, reply: &mut Vec<u8>, data: &[u8], trace: &str) {
        if self.tracing {
            self.trace.push(format!("SENT SB AUTHENTICATION {trace}"));
        }
        reply.extend([IAC, SB, OPT_AUTHENTICATION, AUTH_IS]);
        reply.extend(Self::encode(data));
        reply.extend([IAC, SE]);
    }

    /// IS NTLM med NTLM_CommandCode, NTLM_DataSize och NTLM_BufferType (little-endian) och NTLM-datat.
    fn send_ntlm(&mut self, reply: &mut Vec<u8>, code: u8, token: &[u8]) {
        let mut data = vec![AUTH_TYPE_NTLM, 0, code];
        data.extend((token.len() as u32).to_le_bytes());
        data.extend(NTLM_BUFFER_TOKEN.to_le_bytes());
        data.extend_from_slice(token);
        let name = if code == NTLM_NEGOTIATE { "NTLM_NEGOTIATE" } else { "NTLM_AUTHENTICATE" };
        self.send_auth(reply, &data, &format!("IS NTLM {name} ({} byte)", token.len()));
    }

    fn naws(&self) -> Vec<u8> {
        let mut v = vec![IAC, SB, OPT_NAWS];
        for n in [self.size.0, self.size.1] {
            for b in n.to_be_bytes() {
                v.push(b);
                if b == IAC {
                    v.push(IAC);
                }
            }
        }
        v.extend([IAC, SE]);
        v
    }

    /// Ny fönsterstorlek. Returnerar NAWS-meddelande om servern bett om det.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Option<Vec<u8>> {
        self.size = (cols, rows);
        self.naws_enabled.then(|| self.naws())
    }

    /// Användarens tangenter med lokal flödeskontroll (LFLOW ON): ^S stoppar och ^Q startar
    /// utskriften (med RESTART-ANY även andra tangenter) och skickas inte till servern.
    pub fn filter_input(&mut self, input: &[u8]) -> Vec<u8> {
        if !self.lflow {
            return input.to_vec();
        }
        let mut out = Vec::with_capacity(input.len());
        for &b in input {
            match b {
                XOFF => self.paused = true,
                XON => self.paused = false,
                _ if self.paused && self.restart_any => {
                    self.paused = false;
                }
                _ => out.push(b),
            }
        }
        out
    }

    /// Dubblar IAC i användardata.
    pub fn encode(input: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len());
        for &b in input {
            out.push(b);
            if b == IAC {
                out.push(IAC);
            }
        }
        out
    }
}

/// Namn på autentiseringstyper (RFC 2941) i spårningen.
fn auth_type_name(t: u8) -> String {
    match t {
        AUTH_TYPE_NULL => "NULL".into(),
        2 => "KERBEROS_V5".into(),
        AUTH_TYPE_NTLM => "NTLM".into(),
        other => other.to_string(),
    }
}

/// NTLM_DataSize, NTLM_BufferType och NTLM_Data (MS-TNAP 2.2.2) efter NTLM_CommandCode.
pub fn ntlm_data(rest: &[u8]) -> Option<&[u8]> {
    let size = u32::from_le_bytes(rest.get(0..4)?.try_into().ok()?) as usize;
    rest.get(8..8 + size)
}

type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// Öppnar TLS-tunneln för Telnet/TLS och kontrollerar certifikatet enligt
/// certifikatkontrollen (med fråga till användaren i läget `manual`).
async fn open_tls(params: &ConnectParams, io: &SessionIo, stream: Counting<tokio::net::TcpStream>, port: u16) -> Result<(Reader, Writer), String> {
    let s = &params.settings;
    let hooks = &params.hooks;
    let mode = crate::tls::Validation::parse(s.tls_validation.as_deref())?;
    hooks.trace(&io.events, format!("TLS-handskakning med {} (certifikatkontroll: {mode:?})", s.host));
    let (tls, info) = crate::tls::handshake(stream, &s.host, mode).await?;
    hooks.trace(&io.events, format!("TLS: {} {}, certifikat SHA-256 {}", info.version, info.cipher, info.fingerprint));
    hooks.stats.update(|i| {
        i.tls_version = Some(info.version.clone());
        i.tls_cipher = Some(info.cipher.clone());
        i.certificate_fingerprint = Some(info.fingerprint.clone());
    });
    if let Some(problem) = &info.problem {
        hooks.trace(&io.events, format!("Certifikatet godkändes inte av standardkontrollen: {problem}"));
        match mode {
            crate::tls::Validation::Disabled => io.status(format!("Certifikatet kontrolleras inte ({problem})")),
            crate::tls::Validation::Manual => {
                let key = format!("x509-sha256 {}", info.fingerprint);
                let saved = crate::known_hosts::lookup(&params.known_hosts, &s.host, port, &key).map_err(|e| format!("Kunde inte läsa kända värdar: {e}"))?;
                if saved != crate::known_hosts::Lookup::Known {
                    let prompt = Prompt::Certificate { host: s.host.clone(), port, fingerprint: info.fingerprint.clone(), problem: problem.clone() };
                    match hooks.ask(prompt).await {
                        Some(PromptAnswer::AcceptOnce) => io.status("Certifikatet godtogs för den här anslutningen"),
                        Some(PromptAnswer::AcceptAndSave) => {
                            crate::known_hosts::save(&params.known_hosts, &s.host, port, &key).map_err(|e| format!("Kunde inte spara certifikatet: {e}"))?;
                            io.status("Certifikatet sparades i kända värdar");
                        }
                        _ => return Err(format!("Certifikatet för {}:{port} godtogs inte ({problem})", s.host)),
                    }
                }
            }
            crate::tls::Validation::Standard => unreachable!("standardkontrollen avbryter handskakningen"),
        }
    }
    let (r, w) = tokio::io::split(tls);
    Ok((Box::new(r), Box::new(w)))
}

pub(crate) async fn run(params: ConnectParams, mut io: SessionIo) -> Result<(), String> {
    let s = &params.settings;
    let hooks = params.hooks.clone();
    let raw = s.protocol == Protocol::Raw;
    let port = s.effective_port().ok_or("Port saknas")?;
    io.status(format!("Ansluter till {}:{port}…", s.host));
    hooks.trace(&io.events, format!("Ansluter till {}:{port}", s.host));
    let stream = crate::proxy::connect(&s.host, port, s.proxy.as_ref(), crate::proxy::proxy_password(s.proxy.as_ref()).as_deref()).await?;
    stream.set_nodelay(true).ok();
    hooks.trace(&io.events, format!("TCP-anslutning öppnad ({})", stream.peer_addr().map(|a| a.to_string()).unwrap_or_default()));
    hooks.stats.update(|i| {
        i.protocol = s.protocol.label().to_string();
        i.remote_address = format!("{}:{port}", s.host);
    });
    let stream = Counting { inner: stream, stats: hooks.stats.clone() };
    let (mut reader, mut writer): (Reader, Writer) = if s.protocol == Protocol::TelnetTls {
        open_tls(&params, &io, stream, port).await?
    } else {
        let (r, w) = tokio::io::split(stream);
        (Box::new(r), Box::new(w))
    };
    hooks.stats.update(|i| i.connected_at = Some(std::time::SystemTime::now()));
    let mut codec = TelnetCodec::new(&s.terminal.emulation.replace("-256color", ""), params.cols, params.rows);
    codec.will_lflow = s.telnet_lflow.unwrap_or(true);
    // NTLM-inloggning (på som standard). Med användare och lösenord i sessionen
    // loggar NTLM in med dem, annars med den inloggade Windows-användaren.
    codec.ntlm = !raw && s.telnet_ntlm.unwrap_or(true);
    if let (Some(user), Some(password)) = (s.username.as_deref().filter(|u| !u.is_empty()), params.password.as_deref()) {
        let name = match s.domain.as_deref().filter(|d| !d.is_empty()) {
            Some(d) if !user.contains('\\') && !user.contains('@') => format!("{d}\\{user}"),
            _ => user.to_string(),
        };
        codec.ntlm_credentials = Some(crate::gss::Credentials::parse(&name, password));
    }
    // Utdata som väntar medan utskriften är stoppad med ^S (LFLOW).
    let mut held: Vec<u8> = Vec::new();
    let _ = io.events.send(SessionEvent::Connected);

    let mut buf = vec![0u8; 16 * 1024];
    loop {
        tokio::select! {
            n = reader.read(&mut buf) => {
                let n = n.map_err(|e| e.to_string())?;
                if n == 0 {
                    hooks.trace(&io.events, "Servern stängde anslutningen");
                    return Ok(());
                }
                if raw {
                    io.data(&buf[..n]);
                } else {
                    codec.tracing = hooks.tracing();
                    let (data, reply) = codec.decode(&buf[..n]);
                    for line in std::mem::take(&mut codec.trace) {
                        hooks.trace(&io.events, line);
                    }
                    for line in std::mem::take(&mut codec.status) {
                        hooks.trace(&io.events, line.clone());
                        io.status(line);
                    }
                    if let Some(ok) = codec.ntlm_result.take() {
                        hooks.stats.update(|i| i.auth_method = Some(if ok { "NTLM (MS-TNAP)".into() } else { "NTLM nekad".into() }));
                    }
                    if codec.paused {
                        held.extend_from_slice(&data);
                    } else if !data.is_empty() {
                        io.data(&data);
                    }
                    if !reply.is_empty() {
                        writer.write_all(&reply).await.map_err(|e| e.to_string())?;
                    }
                }
            }
            cmd = io.commands.recv() => match cmd {
                Some(SessionCommand::Input(bytes)) => {
                    let bytes = if raw { bytes } else { codec.filter_input(&bytes) };
                    if !codec.paused && !held.is_empty() {
                        io.data(&std::mem::take(&mut held));
                    }
                    let out = if raw { bytes } else { TelnetCodec::encode(&bytes) };
                    writer.write_all(&out).await.map_err(|e| e.to_string())?;
                }
                Some(SessionCommand::Resize { cols, rows }) => {
                    if !raw && let Some(msg) = codec.resize(cols, rows) {
                        hooks.trace(&io.events, format!("SENT SB NAWS {cols}x{rows}"));
                        writer.write_all(&msg).await.map_err(|e| e.to_string())?;
                    }
                }
                Some(SessionCommand::Special(cmd)) => {
                    // BRK = 243; övriga Telnet-kommandon som de är. Rå TCP har inga kommandon.
                    let code = match cmd {
                        crate::SpecialCommand::Break => 243,
                        crate::SpecialCommand::Telnet(c) => c,
                    };
                    if !raw {
                        writer.write_all(&[IAC, code]).await.map_err(|e| e.to_string())?;
                    }
                }
                Some(SessionCommand::Close) | None => {
                    let _ = writer.shutdown().await;
                    return Ok(());
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiation_and_data() {
        let mut c = TelnetCodec::new("xterm", 80, 24);
        let input = [b'h', IAC, DO, OPT_TTYPE, b'i', IAC, WILL, OPT_ECHO, IAC, DO, 99, IAC, IAC];
        let (data, reply) = c.decode(&input);
        assert_eq!(data, vec![b'h', b'i', IAC]);
        assert_eq!(reply, vec![IAC, WILL, OPT_TTYPE, IAC, DO, OPT_ECHO, IAC, WONT, 99]);
    }

    #[test]
    fn terminal_type_and_naws() {
        let mut c = TelnetCodec::new("xterm", 80, 24);
        let (_, reply) = c.decode(&[IAC, SB, OPT_TTYPE, 1, IAC, SE]);
        assert_eq!(reply, [&[IAC, SB, OPT_TTYPE, 0][..], b"XTERM", &[IAC, SE]].concat());
        assert!(c.resize(100, 30).is_none(), "NAWS först när servern ber om det");
        let (_, reply) = c.decode(&[IAC, DO, OPT_NAWS]);
        assert_eq!(reply, vec![IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS, 0, 100, 0, 30, IAC, SE]);
        assert_eq!(c.resize(255, 24).unwrap(), vec![IAC, SB, OPT_NAWS, 0, 255, 255, 0, 24, IAC, SE]);
    }

    #[test]
    fn split_sequences_across_reads() {
        let mut c = TelnetCodec::new("xterm", 80, 24);
        let (d1, r1) = c.decode(&[b'a', IAC]);
        let (d2, r2) = c.decode(&[WILL, OPT_SGA, b'b']);
        assert_eq!((d1, d2), (vec![b'a'], vec![b'b']));
        assert!(r1.is_empty());
        assert_eq!(r2, vec![IAC, DO, OPT_SGA]);
    }

    #[test]
    fn trace_lists_negotiation() {
        let mut c = TelnetCodec::new("vt100", 80, 24);
        c.tracing = true;
        let _ = c.decode(&[IAC, DO, OPT_TTYPE, IAC, WILL, OPT_ECHO, IAC, DO, OPT_NAWS, IAC, SB, OPT_TTYPE, 1, IAC, SE]);
        assert_eq!(c.trace, vec!["RCVD DO TTYPE", "SENT WILL TTYPE", "RCVD WILL ECHO", "SENT DO ECHO", "RCVD DO NAWS", "SENT WILL NAWS", "SENT SB NAWS …", "RCVD SB TTYPE SEND", "SENT SB TTYPE IS VT100"]);
    }

    /// RFC 1372: WILL LFLOW på DO LFLOW (av med "Will LFLOW" urkryssat), ^S/^Q lokalt
    /// när servern slagit på flödeskontrollen, RESTART-ANY.
    #[test]
    fn lflow_local_flow_control() {
        let mut c = TelnetCodec::new("xterm", 80, 24);
        let (_, reply) = c.decode(&[IAC, DO, OPT_LFLOW]);
        assert_eq!(reply, vec![IAC, WILL, OPT_LFLOW]);
        assert_eq!(c.filter_input(&[XOFF, b'a']), vec![XOFF, b'a'], "före ON skickas allt");
        let _ = c.decode(&[IAC, SB, OPT_LFLOW, LFLOW_ON, IAC, SE]);
        assert_eq!(c.filter_input(&[b'a', XOFF]), vec![b'a']);
        assert!(c.paused);
        assert_eq!(c.filter_input(b"b"), vec![b'b'], "RESTART-XON: bara ^Q startar");
        assert!(c.paused);
        assert_eq!(c.filter_input(&[XON]), Vec::<u8>::new());
        assert!(!c.paused);
        let _ = c.decode(&[IAC, SB, OPT_LFLOW, LFLOW_RESTART_ANY, IAC, SE]);
        c.filter_input(&[XOFF]);
        assert_eq!(c.filter_input(b"x"), Vec::<u8>::new(), "RESTART-ANY: tangenten startar och skickas inte");
        assert!(!c.paused);
        let _ = c.decode(&[IAC, SB, OPT_LFLOW, LFLOW_OFF, IAC, SE]);
        assert_eq!(c.filter_input(&[XOFF]), vec![XOFF]);
        let mut off = TelnetCodec::new("xterm", 80, 24);
        off.will_lflow = false;
        assert_eq!(off.decode(&[IAC, DO, OPT_LFLOW]).1, vec![IAC, WONT, OPT_LFLOW]);
    }

    /// MS-TNAP-ramningen: IS NTLM, modifier 0, NTLM_CommandCode, NTLM_DataSize och NTLM_BufferType
    /// little-endian, IAC dubblerade; utan NTLM i SEND-listan IS NULL; avstängt WONT AUTHENTICATION.
    #[test]
    fn ntlm_authentication_framing() {
        let mut c = TelnetCodec::new("xterm", 80, 24);
        assert_eq!(c.decode(&[IAC, DO, OPT_AUTHENTICATION]).1, vec![IAC, WONT, OPT_AUTHENTICATION], "NTLM av");
        c.ntlm = true;
        assert_eq!(c.decode(&[IAC, DO, OPT_AUTHENTICATION]).1, vec![IAC, WILL, OPT_AUTHENTICATION]);
        // SEND KERBEROS_V5 (2) utan NTLM → IS NULL.
        let (_, reply) = c.decode(&[IAC, SB, OPT_AUTHENTICATION, AUTH_SEND, 2, 0, IAC, SE]);
        assert_eq!(reply, vec![IAC, SB, OPT_AUTHENTICATION, AUTH_IS, AUTH_TYPE_NULL, 0, IAC, SE]);
        let mut reply = Vec::new();
        c.send_ntlm(&mut reply, NTLM_AUTHENTICATE, &[1, IAC, 2]);
        assert_eq!(reply, vec![IAC, SB, OPT_AUTHENTICATION, AUTH_IS, AUTH_TYPE_NTLM, 0, NTLM_AUTHENTICATE, 3, 0, 0, 0, 2, 0, 0, 0, 1, IAC, IAC, 2, IAC, SE]);
        assert_eq!(ntlm_data(&[3, 0, 0, 0, 2, 0, 0, 0, 7, 8, 9, 10]), Some(&[7u8, 8, 9][..]));
        assert_eq!(ntlm_data(&[9, 0, 0, 0, 2, 0, 0, 0, 7]), None, "för kort NTLM_Data");
        // NTLM_REJECT utan pågående kontext ger status och resultat.
        let _ = c.decode(&[IAC, SB, OPT_AUTHENTICATION, AUTH_REPLY, AUTH_TYPE_NTLM, 0, NTLM_REJECT, IAC, SE]);
        assert_eq!(c.ntlm_result, Some(false));
        assert_eq!(c.status, vec!["NTLM-inloggningen nekades av servern"]);
    }

    #[test]
    fn encode_escapes_iac() {
        assert_eq!(TelnetCodec::encode(&[1, IAC, 2]), vec![1, IAC, IAC, 2]);
    }
}
