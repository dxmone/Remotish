//! Anslutningssekvens och aktiv session.

use std::io::{self, Write as _};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs as _};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use ironrdp_blocking::Framed;
use ironrdp_cliprdr::CliprdrClient;
use ironrdp_cliprdr::pdu::{ClipboardFormatId, FileDescriptor};
use ironrdp_connector::sspi;
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::sspi::network_client::NetworkClient;
use ironrdp_connector::{
    ClientConnector, ClientConnectorState, ConnectionOutcome, ConnectionResult, ConnectorError, ConnectorErrorKind, Credentials, DesktopSize,
    Sequence as _, State as _,
};
use ironrdp_core::WriteBuf;
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_displaycontrol::pdu::MonitorLayoutEntry;
use ironrdp_dvc::DrdynvcClient;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::{Database, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType};
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_pdu::nego::SecurityProtocol;
use ironrdp_pdu::rdp::capability_sets::{InputFlags, MajorPlatformType, RailSupportLevel};
use ironrdp_pdu::rdp::client_info::{CompressionType, PerformanceFlags, TimezoneInfo};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput, GracefulDisconnectReason};
use rustls::{ClientConnection, StreamOwned};

use crate::clipboard::{self, ClipEvent, ClipQueue};
use crate::known_hosts::{self, Check};
use crate::net::{self, Event, PumpSock};
use crate::output::{Damage, Output, Pointer, Region};
use crate::protocol::{Config, InputEvent};
use crate::tls;

type TlsFramed = Framed<StreamOwned<ClientConnection, PumpSock>>;

/// Hur sessionen slutade.
pub enum Outcome {
    /// Normal stängning (Close från appen).
    Normal,
    /// Fel eller serverinitierad frånkoppling; texten skickas i Closed.
    Error(String),
    /// Användaren loggade ut ur Windows i sessionen (inte en frånkoppling): appen stänger fliken.
    LoggedOff,
}

/// Är frånkopplingen en utloggning som användaren själv gjorde i sessionen (Start → Logga ut)?
/// Servern skickar då Set Error Info `LogoffByUser`. En vanlig frånkoppling, tidsgräns eller en
/// administratör som loggar ut någon annan räknas inte.
pub fn is_user_logoff(reason: &GracefulDisconnectReason) -> bool {
    use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
    matches!(reason, GracefulDisconnectReason::Other(d)
        if *d == ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::LogoffByUser).description())
}

/// Kerberos stöds inte; NTLM räcker. sspi anropar bara detta för KDC-trafik.
struct NoNetworkClient;

impl NetworkClient for NoNetworkClient {
    fn send(&self, _request: &NetworkRequest) -> sspi::Result<Vec<u8>> {
        Err(sspi::Error::new(
            sspi::ErrorKind::NoAuthenticatingAuthority,
            "Kerberos/KDC-trafik stöds inte av remotish-rdp",
        ))
    }
}

/// Formaterar ett fel med hela orsakskedjan.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        let s_text = s.to_string();
        if !text.contains(&s_text) {
            text.push_str(": ");
            text.push_str(&s_text);
        }
        source = s.source();
    }
    text
}

fn describe_connector_error(e: &ConnectorError) -> String {
    let chain = error_chain(e);
    match e.kind() {
        ConnectorErrorKind::Credssp(_) => format!("Autentiseringen (NLA/CredSSP) misslyckades – kontrollera användarnamn och lösenord ({chain})"),
        ConnectorErrorKind::AccessDenied => format!("Åtkomst nekad av servern ({chain})"),
        ConnectorErrorKind::Negotiation(_) => format!("Säkerhetsförhandlingen med servern misslyckades ({chain})"),
        _ => format!("Anslutningen misslyckades: {chain}"),
    }
}

fn build_connector_config(c: &Config) -> ironrdp_connector::Config {
    ironrdp_connector::Config {
        desktop_size: DesktopSize {
            width: c.width,
            height: c.height,
        },
        monitor_layout: None,
        desktop_scale_factor: 0,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        // TLS (grafisk inloggning) tillåts eftersom t.ex. xrdp inte gör NLA; CredSSP används
        // när servern väljer det.
        enable_tls: true,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword {
            username: c.username.clone(),
            password: c.password.clone(),
        },
        domain: c.domain.clone().filter(|d| !d.is_empty()),
        client_build: 0,
        client_name: "remotish".to_owned(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        // Klientens layout (som mstsc), så att scancodes ger samma tecken som lokalt.
        // 0 = låt servern använda sin standardlayout.
        keyboard_layout: c.keyboard_layout,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: None,
        dig_product_id: String::new(),
        client_dir: "C:\\Windows\\System32\\mstscax.dll".to_owned(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: MajorPlatformType::WINDOWS,
        hardware_id: None,
        request_data: None,
        // Logga in direkt med angivna uppgifter även i TLS-läge (utan NLA).
        autologon: true,
        enable_audio_playback: false,
        enable_audio_capture: false,
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        compression_type: Some(CompressionType::Rdp61),
        // Pekaren ritas inte in i bilden: appen visar serverns pekarbild som lokal muspekare
        // (som mstsc), så att den följer musen utan fördröjning. Inritad i bilden släpar den
        // efter med en bildruta eller fler, och den lokala pekaren syns samtidigt.
        enable_server_pointer: true,
        pointer_software_rendering: false,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
    }
}

/// Som `ironrdp_blocking::connect_begin`, men X.224-förfrågan får flaggan
/// `RESTRICTED_ADMIN_MODE_REQUIRED` (IronRDP sätter inga flaggor), så att servern loggar in med
/// nätverksinloggningen från CredSSP utan lösenord.
fn sso_connect_begin<S: Sync + io::Read + io::Write>(framed: &mut Framed<S>, connector: &mut ClientConnector) -> ironrdp_connector::ConnectorResult<ironrdp_blocking::ShouldUpgrade> {
    let mut buf = WriteBuf::new();
    if connector.next_pdu_hint().is_none() {
        let written = connector.step_no_input(&mut buf)?;
        if let Some(n) = written.size() {
            let mut pdu = buf[..n].to_vec();
            if !crate::sso::require_restricted_admin(&mut pdu) {
                eprintln!("remotish-rdp: kunde inte sätta Restricted Admin i X.224-förfrågan");
            }
            framed.write_all(&pdu).map_err(|e| ironrdp_connector::custom_err!("write connection request", e))?;
        }
    }
    while !connector.should_perform_security_upgrade() {
        ironrdp_blocking::single_sequence_step(framed, connector, &mut buf)?;
    }
    Ok(ironrdp_blocking::skip_connect_begin(connector))
}

/// Längden på ett `TSRequest` (BER-sekvens), för att läsa hela CredSSP-meddelanden ur strömmen.
#[derive(Debug)]
struct TsRequestHint;

impl ironrdp_pdu::PduHint for TsRequestHint {
    fn find_size(&self, bytes: &[u8]) -> ironrdp_core::DecodeResult<Option<(bool, usize)>> {
        match sspi::credssp::TsRequest::read_length(bytes) {
            Ok(n) => Ok(Some((true, n))),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            Err(_) => Err(ironrdp_core::other_err!("TsRequestHint", "ogiltigt CredSSP-meddelande")),
        }
    }
}

/// Ett meddelande med fast längd (`Early User Authorization Result`, 4 byte).
#[derive(Debug)]
struct FixedHint(usize);

impl ironrdp_pdu::PduHint for FixedHint {
    fn find_size(&self, _: &[u8]) -> ironrdp_core::DecodeResult<Option<(bool, usize)>> {
        Ok(Some((true, self.0)))
    }
}

/// CredSSP med den inloggade Windows-användaren (se `sso.rs`). Med HYBRID_EX följer serverns
/// `Early User Authorization Result` (MS-RDPBCGR 2.2.10.2): 0 = godkänd, annars nekad.
fn sso_credssp(framed: &mut TlsFramed, host: &str, public_key: Vec<u8>, hybrid_ex: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use crate::sso::{CredsspClient, Next, windows::Sspi};
        let w = |framed: &mut TlsFramed, m: &[u8]| framed.write_all(m).map_err(|e| io_err("CredSSP", e));
        let mut client = CredsspClient::new(Sspi::client(&format!("TERMSRV/{host}"))?, public_key)?;
        let first = client.start()?;
        w(framed, &first)?;
        loop {
            let pdu = framed.read_by_hint(&TsRequestHint).map_err(|e| io_err("CredSSP", e))?;
            match client.step(&pdu)? {
                Next::Send(m) => w(framed, &m)?,
                Next::Finish(m) => {
                    w(framed, &m)?;
                    break;
                }
            }
        }
        if hybrid_ex {
            let r = framed.read_by_hint(&FixedHint(4)).map_err(|e| io_err("CredSSP", e))?;
            let code = u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
            if code != 0 {
                return Err(format!(
                    "Servern nekade inloggningen med Windows-kontot (kod {code}). Restricted Admin kräver att servern tillåter det och att du är administratör där."
                ));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (framed, host, public_key, hybrid_ex);
        Err("Inloggning med Windows-kontot finns bara i Windows".to_owned())
    }
}

fn tcp_connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("Kunde inte slå upp {host}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("Kunde inte slå upp {host}: inga adresser"));
    }
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(15)) {
            Ok(s) => return Ok(s),
            Err(e) => last_err = Some(format!("{addr}: {e}")),
        }
    }
    Err(format!(
        "Kunde inte ansluta till {host}:{port} ({})",
        last_err.unwrap_or_default()
    ))
}

fn io_err(context: &str, e: io::Error) -> String {
    format!("{context}: {e}")
}

/// Kör hela sessionen. Returnerar hur den slutade.
pub fn run(config: Config, out: &mut Output, rx: Receiver<Event>, tx: Sender<Event>) -> Outcome {
    match run_inner(&config, out, rx, tx) {
        Ok(o) => o,
        Err(e) => Outcome::Error(e),
    }
}

/// Felhantering i anslutningsfasen: om användaren redan bett om att stänga är det en normal stängning.
fn connect_failed(close_requested: bool, msg: String) -> Result<Outcome, String> {
    if close_requested { Ok(Outcome::Normal) } else { Err(msg) }
}

fn run_inner(config: &Config, out: &mut Output, rx: Receiver<Event>, tx: Sender<Event>) -> Result<Outcome, String> {
    let o = |r: io::Result<()>| r.map_err(|e| io_err("Kunde inte skriva till stdout", e));

    o(out.status(&format!("Ansluter till {}:{}…", config.host, config.port)))?;
    let tcp = tcp_connect(&config.host, config.port)?;
    let _ = tcp.set_nodelay(true);
    let client_addr = tcp.local_addr().map_err(|e| io_err("Lokal adress", e))?;
    let reader = tcp.try_clone().map_err(|e| io_err("Kunde inte klona socketen", e))?;
    net::spawn_tcp_reader(reader, tx);

    let sock = PumpSock::new(rx, tcp);
    let mut framed = Framed::new(sock);
    // Dynamiska kanaler: Display Control (MS-RDPEDISP) för storleksbyte under sessionen.
    let drdynvc = DrdynvcClient::new().with_dynamic_channel(DisplayControlClient::new(|_| Ok(Vec::new())));
    let mut connector = ClientConnector::new(build_connector_config(config), client_addr).with_static_channel(drdynvc);
    let clip_queue = config.clipboard.then(|| {
        let queue = ClipQueue::default();
        connector.attach_static_channel(CliprdrClient::new(Box::new(clipboard::Backend::new(queue.clone()))));
        queue
    });

    // Windows-inloggning (SSO): inget lösenord, CredSSP med Windows SSPI och Restricted Admin (sso.rs).
    let sso = config.sso && config.password.is_empty();
    let begun = if sso { sso_connect_begin(&mut framed, &mut connector) } else { ironrdp_blocking::connect_begin(&mut framed, &mut connector) };
    let should_upgrade = match begun {
        Ok(s) => s,
        Err(e) => {
            let closing = framed.get_inner().0.close_requested;
            return connect_failed(closing, describe_connector_error(&e));
        }
    };

    o(out.status("Upprättar TLS…"))?;
    let (sock, leftover) = framed.into_inner();
    if !leftover.is_empty() {
        return Err("Oväntade data från servern före TLS-uppgraderingen".to_owned());
    }
    let upgraded = match tls::upgrade(sock, &config.host) {
        Ok(u) => u,
        Err(e) => return Err(format!("TLS-handskakningen misslyckades: {e}")),
    };

    // TOFU-kontroll innan några inloggningsuppgifter skickas.
    let fp = known_hosts::fingerprint(&upgraded.cert_der);
    match known_hosts::check_and_store(Path::new(&config.known_hosts), &config.host, config.port, &fp) {
        Ok(Check::Added) => o(out.status(&format!("Nytt certifikat sparat: {fp}")))?,
        Ok(Check::Known) => eprintln!("remotish-rdp: certifikatet känt ({fp})"),
        Err(e) => {
            upgraded.stream.sock.shutdown();
            return Err(e);
        }
    }

    let upgraded_marker = ironrdp_blocking::mark_as_upgraded(should_upgrade, &mut connector);
    let mut framed: TlsFramed = Framed::new(upgraded.stream);

    if sso {
        if !connector.should_perform_credssp() {
            return Err("Inloggning med Windows-kontot kräver att servern använder NLA (CredSSP), men servern valde inloggning utan NLA".to_owned());
        }
        let hybrid_ex = matches!(connector.state, ClientConnectorState::Credssp { selected_protocol } if selected_protocol.contains(SecurityProtocol::HYBRID_EX));
        o(out.status("Loggar in med Windows-kontot…"))?;
        if let Err(e) = sso_credssp(&mut framed, &config.host, upgraded.public_key.clone(), hybrid_ex) {
            let closing = framed.get_inner().0.sock.close_requested;
            return connect_failed(closing, e);
        }
        connector.mark_credssp_as_done();
    }

    o(out.status("Loggar in…"))?;
    let outcome = ironrdp_blocking::connect_finalize(
        upgraded_marker,
        connector,
        &mut framed,
        &mut NoNetworkClient,
        config.host.clone().into(),
        upgraded.public_key,
        None,
    );
    let result = match outcome {
        Ok(ConnectionOutcome::Connected(r)) => r,
        Ok(ConnectionOutcome::Redirected(_)) => {
            return Err("Servern begärde omdirigering till en annan värd, vilket inte stöds".to_owned());
        }
        Err(e) => {
            let closing = framed.get_inner().0.sock.close_requested;
            return connect_failed(closing, describe_connector_error(&e));
        }
    };

    active_session(config, out, framed, result, clip_queue)
}

struct Active {
    stage: ActiveStage,
    image: DecodedImage,
    db: Database,
    damage: Damage,
    last_flush: Instant,
    closing_deadline: Option<Instant>,
    result_io_channel: u16,
    result_user_channel: u16,
    clip: Option<Clip>,
    /// Begärd ny storlek (bredd, höjd, skalning) som väntar på att Display Control blir redo.
    pending_resize: Option<(u16, u16, u16)>,
    /// Skickad storleksbegäran som väntar på svar: (justerad bredd, höjd, begärd bredd, höjd, när).
    resize_sent: Option<(u16, u16, u16, u16, Instant)>,
    /// Display Control används (av i konfigurationen, eller när servern struntat i en begäran).
    display_control: bool,
    connected_at: Instant,
    /// Ny pekare från servern som ska skickas till appen (bara den senaste behövs).
    pointer: Option<Pointer>,
}

/// Urklippets tillstånd i sessionen.
struct Clip {
    queue: ClipQueue,
    /// Lokalt urklipp som erbjudits servern.
    local: Option<String>,
    /// Format vi begärt av servern, i ordning (svaren anger inget format).
    requested: std::collections::VecDeque<ClipboardFormatId>,
    /// Lokalt kopierade filer som erbjudits servern (fillistan), i stället för text.
    offered_files: Option<Vec<FileDescriptor>>,
    /// Sökvägarna bakom fillistan, för serverns FileContents-förfrågningar.
    files: clipboard::LocalFiles,
    /// Senaste genomgång av utgångna lås och överföringar (IronRDP:s `drive_timeouts`).
    swept: Instant,
}

/// Så ofta urklippskanalens lås och överföringar gås igenom.
const CLIP_SWEEP_INTERVAL: Duration = Duration::from_secs(5);

const FLUSH_INTERVAL: Duration = Duration::from_millis(16);
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// Så länge efter anslutningen Display Control får på sig att bli redo innan en storleksändring
/// räknas som "stöds inte" (appen ansluter då om med den nya storleken).
const DISPLAY_CONTROL_WAIT: Duration = Duration::from_secs(6);
/// Så länge servern får på sig att byta storlek efter en Display Control-begäran. Vissa servrar
/// (t.ex. xrdp 0.9 med Xorg) erbjuder kanalen men struntar i begäran; då räknas det som "stöds inte".
const RESIZE_CONFIRM_WAIT: Duration = Duration::from_secs(5);

fn active_session(
    config: &Config,
    out: &mut Output,
    mut framed: TlsFramed,
    result: ConnectionResult,
    clip_queue: Option<ClipQueue>,
) -> Result<Outcome, String> {
    let o = |r: io::Result<()>| r.map_err(|e| io_err("Kunde inte skriva till stdout", e));

    if !result
        .input_flags
        .intersects(InputFlags::FASTPATH_INPUT | InputFlags::FASTPATH_INPUT_2)
    {
        eprintln!("remotish-rdp: varning: servern annonserar inte fast-path-indata; skickar ändå fast-path");
    }

    let width = result.desktop_size.width;
    let height = result.desktop_size.height;
    if width != config.width || height != config.height {
        eprintln!(
            "remotish-rdp: servern valde {width}x{height} i stället för {}x{}",
            config.width, config.height
        );
    }
    let activation_factory = result.activation_factory;
    let mut a = Active {
        stage: ActiveStageBuilder {
            static_channels: result.static_channels,
            user_channel_id: result.user_channel_id,
            io_channel_id: result.io_channel_id,
            message_channel_id: result.message_channel_id,
            share_id: result.share_id,
            compression_type: result.compression_type,
            enable_server_pointer: result.enable_server_pointer,
            pointer_software_rendering: result.pointer_software_rendering,
        }
        .build(),
        image: DecodedImage::new(PixelFormat::RgbA32, width, height),
        db: Database::new(),
        damage: Damage::default(),
        last_flush: Instant::now(),
        closing_deadline: None,
        result_io_channel: activation_factory.io_channel_id(),
        result_user_channel: activation_factory.user_channel_id(),
        clip: clip_queue.map(|queue| Clip {
            queue,
            local: None,
            requested: Default::default(),
            offered_files: None,
            files: Default::default(),
            swept: Instant::now(),
        }),
        pending_resize: None,
        resize_sent: None,
        display_control: config.display_control,
        connected_at: Instant::now(),
        pointer: None,
    };

    // Aktiv fas: icke-blockerande läsningar från kanalen.
    let sock = &mut framed.get_inner_mut().0.sock;
    sock.blocking = false;
    // Indata som kom under anslutningen är inaktuell; behåll bara en eventuell Close, senaste
    // urklipp och senaste storlek.
    for ev in sock.take_inputs() {
        match ev {
            InputEvent::Close => return Ok(Outcome::Normal),
            InputEvent::Clipboard(text) => {
                if let Some(c) = &mut a.clip {
                    c.local = Some(text);
                    c.offered_files = None;
                }
            }
            InputEvent::ClipboardFiles(paths) => {
                if let Some(c) = &mut a.clip {
                    let (list, sources) = clipboard::collect_files(&paths);
                    c.local = None;
                    c.offered_files = (!list.is_empty()).then_some(list);
                    c.files.set(sources);
                }
            }
            InputEvent::Resize { width, height, scale } => a.pending_resize = Some((width, height, scale)),
            _ => {}
        }
    }

    o(out.status("Ansluten"))?;
    o(out.connected(width, height))?;

    // Be om en fullständig omritning så att appen får hela skärmen tidigt.
    match a
        .stage
        .request_full_redraw(width, height, result.refresh_rect_support, result.suppress_output_support)
    {
        Ok(frames) => {
            for f in frames {
                write_frame(&mut framed, &f)?;
            }
        }
        Err(e) => eprintln!("remotish-rdp: kunde inte begära omritning: {e}"),
    }

    loop {
        // 1. Indata från appen.
        let inputs = framed.get_inner_mut().0.sock.take_inputs();
        for ev in inputs {
            handle_input(&mut a, &mut framed, out, ev)?;
        }

        // 2. PDU:er från servern (med tidsgräns så att indata och grafik inte svälts ut).
        let drain_start = Instant::now();
        let mut more_pending = false;
        loop {
            match framed.read_pdu() {
                Ok((action, payload)) => {
                    let received_at = framed.last_read_at();
                    let outputs = a
                        .stage
                        .process(&mut a.image, action, &payload, received_at)
                        .map_err(|e| format!("Fel vid avkodning av data från servern: {}", error_chain(&e)))?;
                    if let Some(done) =
                        handle_outputs(&mut a, &mut framed, out, outputs, &activation_factory)?
                    {
                        flush_damage(&mut a, out)?;
                        return Ok(done);
                    }
                    if drain_start.elapsed() >= FLUSH_INTERVAL {
                        more_pending = true;
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    flush_damage(&mut a, out)?;
                    if a.closing_deadline.is_some() {
                        return Ok(Outcome::Normal);
                    }
                    return Ok(Outcome::Error(match e.kind() {
                        io::ErrorKind::UnexpectedEof => "Servern stängde anslutningen".to_owned(),
                        _ => format!("Anslutningen till servern bröts: {e}"),
                    }));
                }
            }
        }

        // Pekarbyte skickas direkt, före bilden.
        if let Some(p) = a.pointer.take() {
            o(out.pointer(&p))?;
        }

        // Urklipp och storleksbyte som väntar.
        handle_clipboard(&mut a, &mut framed, out)?;
        try_resize(&mut a, &mut framed, out)?;
        check_resize_answered(&mut a, out)?;

        // 3. Grafik till appen, högst var 16:e ms.
        let since = a.last_flush.elapsed();
        if !a.damage.is_empty() && since >= FLUSH_INTERVAL {
            flush_damage(&mut a, out)?;
        }

        // 4. Stängning pågår: vänta inte för evigt på servern.
        if let Some(deadline) = a.closing_deadline
            && Instant::now() >= deadline
        {
            return Ok(Outcome::Normal);
        }

        // 5. Vänta på nästa händelse.
        let sock = &mut framed.get_inner_mut().0.sock;
        if more_pending || sock.has_net_data() {
            continue;
        }
        let timeout = if a.pending_resize.is_some() {
            Duration::from_millis(100)
        } else if a.damage.is_empty() {
            Duration::from_millis(250)
        } else {
            FLUSH_INTERVAL.saturating_sub(a.last_flush.elapsed())
        };
        if !timeout.is_zero() {
            sock.wait(timeout);
        }
    }
}

fn write_frame(framed: &mut TlsFramed, frame: &[u8]) -> Result<(), String> {
    if frame.is_empty() {
        return Ok(());
    }
    framed
        .write_all(frame)
        .and_then(|()| framed.get_inner_mut().0.flush())
        .map_err(|e| format!("Kunde inte skicka till servern: {e}"))
}

fn flush_damage(a: &mut Active, out: &mut Output) -> Result<(), String> {
    a.last_flush = Instant::now();
    if a.damage.is_empty() {
        return Ok(());
    }
    for r in a.damage.take() {
        out.rect(&a.image, r)
            .map_err(|e| io_err("Kunde inte skriva till stdout", e))?;
    }
    out.end_frame().map_err(|e| io_err("Kunde inte skriva till stdout", e))
}

fn add_damage(a: &mut Active, r: &ironrdp_pdu::geometry::InclusiveRectangle) {
    if let Some(region) = Region::from_inclusive(r, a.image.width(), a.image.height()) {
        a.damage.add(region);
    }
}

/// Hanterar utdata från `ActiveStage`. Returnerar `Some` om sessionen är slut.
fn handle_outputs(
    a: &mut Active,
    framed: &mut TlsFramed,
    out: &mut Output,
    outputs: Vec<ActiveStageOutput>,
    factory: &ironrdp_connector::connection_activation::ConnectionActivationFactory,
) -> Result<Option<Outcome>, String> {
    for output in outputs {
        match output {
            ActiveStageOutput::ResponseFrame(frame) => write_frame(framed, &frame)?,
            ActiveStageOutput::GraphicsUpdate(r) => add_damage(a, &r),
            ActiveStageOutput::Terminate(reason) => {
                if a.closing_deadline.is_some() {
                    return Ok(Some(Outcome::Normal));
                }
                if is_user_logoff(&reason) {
                    return Ok(Some(Outcome::LoggedOff));
                }
                let text = match reason {
                    // Servern skickar "user requested" även när t.ex. en annan anslutning tar över sessionen.
                    GracefulDisconnectReason::UserInitiated => "Servern avslutade sessionen".to_owned(),
                    GracefulDisconnectReason::ServerInitiated => "Servern kopplade från sessionen".to_owned(),
                    GracefulDisconnectReason::Other(d) => format!("Servern kopplade från sessionen: {d}"),
                };
                return Ok(Some(Outcome::Error(text)));
            }
            ActiveStageOutput::DeactivateAll => reactivate(a, framed, out, factory)?,
            ActiveStageOutput::LogonErrors(info) => {
                eprintln!("remotish-rdp: inloggningsfel/varning från servern: {info:?}");
            }
            ActiveStageOutput::ServerRedirection(_) => {
                return Ok(Some(Outcome::Error(
                    "Servern begärde omdirigering till en annan värd, vilket inte stöds".to_owned(),
                )));
            }
            ActiveStageOutput::AutoReconnectFailed => {
                eprintln!("remotish-rdp: servern vägrade automatisk återanslutning");
            }
            ActiveStageOutput::SaveSessionInfo { logon_complete } => {
                eprintln!("remotish-rdp: sessionsinfo (inloggning klar: {logon_complete})");
            }
            // Pekaren visas av appen. Serverns positionsbyten ignoreras: den lokala pekaren går
            // inte att flytta från webbvyn, och den följer redan musen.
            ActiveStageOutput::PointerDefault => a.pointer = Some(Pointer::Default),
            ActiveStageOutput::PointerHidden => a.pointer = Some(Pointer::Hidden),
            ActiveStageOutput::PointerBitmap(p) => a.pointer = Some(Pointer::Bitmap(p)),
            _ => {}
        }
    }
    Ok(None)
}

/// Deaktivering–återaktivering (t.ex. vid storleksändring på serversidan).
fn reactivate(
    a: &mut Active,
    framed: &mut TlsFramed,
    out: &mut Output,
    factory: &ironrdp_connector::connection_activation::ConnectionActivationFactory,
) -> Result<(), String> {
    use ironrdp_connector::connection_activation::ConnectionActivationState;

    eprintln!("remotish-rdp: servern begärde återaktivering");
    framed.get_inner_mut().0.sock.blocking = true;
    let mut seq = factory.create();
    let mut buf = WriteBuf::new();
    let res: Result<(), String> = (|| {
        while !seq.state().is_terminal() {
            buf.clear();
            let written = if let Some(hint) = seq.next_pdu_hint() {
                let pdu = framed
                    .read_by_hint(hint)
                    .map_err(|e| format!("Återaktiveringen misslyckades: {e}"))?;
                let pdu = match compressed_finalization_pdu(a, &pdu, framed.last_read_at())? {
                    Compressed::No => pdu.to_vec(),
                    Compressed::Skip => continue,
                    Compressed::Replace(frame) => frame,
                };
                seq.step(&pdu, framed.last_read_at(), &mut buf)
            } else {
                seq.step_no_input(&mut buf)
            }
            .map_err(|e| format!("Återaktiveringen misslyckades: {}", error_chain(&e)))?;
            if let Some(n) = written.size() {
                write_frame(framed, &buf[..n])?;
            }
        }
        Ok(())
    })();
    framed.get_inner_mut().0.sock.blocking = false;
    res?;

    match seq.connection_activation_state() {
        ConnectionActivationState::Finalized {
            desktop_size,
            share_id,
            static_channel_chunk_size,
            enable_server_pointer,
            pointer_software_rendering,
            ..
        } => {
            if !a.stage.reactivate(
                a.result_io_channel,
                a.result_user_channel,
                share_id,
                enable_server_pointer,
                pointer_software_rendering,
                static_channel_chunk_size,
            ) {
                return Err("Återaktiveringen misslyckades: ogiltig kanalstorlek".to_owned());
            }
            a.resize_sent = None;
            if desktop_size.width != a.image.width() || desktop_size.height != a.image.height() {
                a.image = DecodedImage::new(PixelFormat::RgbA32, desktop_size.width, desktop_size.height);
                a.damage.clear();
                out.desktop_resize(desktop_size.width, desktop_size.height)
                    .map_err(|e| io_err("Kunde inte skriva till stdout", e))?;
            }
            // Skicka hela skärmen igen efter återaktivering.
            a.damage.add(Region {
                x: 0,
                y: 0,
                w: a.image.width(),
                h: a.image.height(),
            });
            Ok(())
        }
        ConnectionActivationState::Redirected { .. } => {
            Err("Servern begärde omdirigering till en annan värd, vilket inte stöds".to_owned())
        }
        other => Err(format!("Återaktiveringen slutade i oväntat tillstånd {}", other.name())),
    }
}

/// Vad återaktiveringen ska göra med en mottagen PDU (se [`compressed_finalization_pdu`]).
enum Compressed {
    /// Inte bulkkomprimerad: ges till sekvensen som den är.
    No,
    /// Komprimerad PDU som sekvensen inte behöver (t.ex. Synchronize/Control): hoppas över.
    Skip,
    /// Komprimerad Font Map: sekvensen får en okomprimerad motsvarighet.
    Replace(Vec<u8>),
}

/// xrdp 0.10 bulkkomprimerar (MPPC) data-PDU:erna i slutfasen av en återaktivering när
/// komprimering förhandlats, men IronRDP:s aktiveringssekvens kan inte packa upp dem (och
/// avbryter med "unexpected server message"). Komprimeringshistoriken delas med resten av
/// sessionen, så PDU:n måste packas upp av sessionens egen uppackare: den körs genom
/// `ActiveStage::process` (som packar upp och sedan avvisar den som okänd i aktiv fas). Font Map
/// (det sista sekvensen väntar på, med fast innehåll enligt MS-RDPBCGR 2.2.1.22.1) ersätts med en
/// okomprimerad kopia; övriga meddelanden i slutfasen behövs inte för att slutföra sekvensen.
fn compressed_finalization_pdu(
    a: &mut Active,
    frame: &[u8],
    received_at: Option<ironrdp_core::MonotonicInstant>,
) -> Result<Compressed, String> {
    use ironrdp_pdu::rdp::headers::{ShareControlHeader, ShareControlPdu, ShareDataHeader, ShareDataPdu, ShareDataPduType, StreamPriority};

    let Ok(indication) = ironrdp_pdu::mcs::decode_send_data_indication(frame) else {
        return Ok(Compressed::No);
    };
    let (initiator_id, channel_id) = (indication.initiator_id, indication.channel_id);
    let Ok(ctx) = ironrdp_pdu::rdp::headers::decode_share_data(indication) else {
        return Ok(Compressed::No);
    };
    let ShareDataPdu::Compressed { pdu_type, .. } = ctx.pdu else {
        return Ok(Compressed::No);
    };
    match a.stage.process(&mut a.image, ironrdp_pdu::Action::X224, frame, received_at) {
        Ok(outputs) => {
            if let Some(ActiveStageOutput::Terminate(reason)) =
                outputs.into_iter().find(|o| matches!(o, ActiveStageOutput::Terminate(_)))
            {
                return Err(format!("Servern kopplade från under återaktiveringen: {reason:?}"));
            }
        }
        // Väntat: PDU:n packas upp (historiken uppdateras) men hör inte till aktiv fas.
        Err(e) => {
            let text = error_chain(&e);
            if text.contains("decompress") {
                return Err(format!("Återaktiveringen misslyckades: {text}"));
            }
        }
    }
    eprintln!("remotish-rdp: komprimerad {pdu_type:?} under återaktivering packad upp av sessionen");
    if pdu_type != ShareDataPduType::FontMap {
        return Ok(Compressed::Skip);
    }
    let share = ShareControlHeader {
        share_control_pdu: ShareControlPdu::Data(ShareDataHeader {
            share_data_pdu: ShareDataPdu::FontMap(ironrdp_pdu::rdp::finalization_messages::FontPdu::default()),
            stream_priority: StreamPriority::Medium,
            compression_flags: ironrdp_pdu::rdp::headers::CompressionFlags::empty(),
            compression_type: ironrdp_pdu::rdp::client_info::CompressionType::K8,
        }),
        pdu_source: ctx.pdu_source,
        share_id: ctx.share_id,
    };
    let user_data = ironrdp_core::encode_vec(&share).map_err(|e| format!("Kunde inte koda Font Map: {e}"))?;
    let indication = ironrdp_pdu::mcs::SendDataIndication {
        initiator_id,
        channel_id,
        user_data: user_data.into(),
    };
    ironrdp_core::encode_vec(&ironrdp_pdu::x224::X224(indication))
        .map(Compressed::Replace)
        .map_err(|e| format!("Kunde inte koda Font Map: {e}"))
}

fn mouse_button(b: u8) -> Option<ironrdp_input::MouseButton> {
    // Protokollet: 0 vänster, 1 höger, 2 mitten, 3 bakåt, 4 framåt (IronRDP numrerar
    // mitten/höger tvärtom). Bakåt/framåt går som utökade mushändelser (X1/X2).
    match b {
        0 => Some(ironrdp_input::MouseButton::Left),
        1 => Some(ironrdp_input::MouseButton::Right),
        2 => Some(ironrdp_input::MouseButton::Middle),
        3 => Some(ironrdp_input::MouseButton::X1),
        4 => Some(ironrdp_input::MouseButton::X2),
        _ => None,
    }
}

fn input_operation(a: &Active, ev: InputEvent) -> Option<Operation> {
    match ev {
        InputEvent::Key {
            scancode,
            extended,
            down,
        } => {
            let ext = extended || (scancode & 0xFF00) == 0xE000;
            let code = Scancode::from_u8(ext, (scancode & 0xFF) as u8);
            Some(if down {
                Operation::KeyPressed(code)
            } else {
                Operation::KeyReleased(code)
            })
        }
        InputEvent::MouseMove { x, y } => Some(Operation::MouseMove(MousePosition {
            x: x.min(a.image.width().saturating_sub(1)),
            y: y.min(a.image.height().saturating_sub(1)),
        })),
        InputEvent::MouseButton { button, down } => {
            let b = mouse_button(button)?;
            Some(if down {
                Operation::MouseButtonPressed(b)
            } else {
                Operation::MouseButtonReleased(b)
            })
        }
        InputEvent::Wheel { delta, horizontal } => Some(Operation::WheelRotations(WheelRotations {
            is_vertical: !horizontal,
            rotation_units: delta,
        })),
        InputEvent::Unicode { codepoint, down } => {
            let Some(ch) = char::from_u32(codepoint) else {
                eprintln!("remotish-rdp: ogiltig Unicode-kodpunkt {codepoint:#x}");
                return None;
            };
            Some(if down {
                Operation::UnicodeKeyPressed(ch)
            } else {
                Operation::UnicodeKeyReleased(ch)
            })
        }
        InputEvent::Resize { .. } | InputEvent::Clipboard(_) | InputEvent::ClipboardFiles(_) | InputEvent::Close => None,
    }
}

fn send_input_events(a: &mut Active, framed: &mut TlsFramed, events: &[FastPathInputEvent]) -> Result<(), String> {
    if events.is_empty() {
        return Ok(());
    }
    let outputs = a
        .stage
        .process_fastpath_input(&mut a.image, events)
        .map_err(|e| format!("Kunde inte koda indata: {}", error_chain(&e)))?;
    for output in outputs {
        match output {
            ActiveStageOutput::ResponseFrame(frame) => write_frame(framed, &frame)?,
            ActiveStageOutput::GraphicsUpdate(r) => add_damage(a, &r),
            _ => {}
        }
    }
    Ok(())
}

fn handle_input(a: &mut Active, framed: &mut TlsFramed, out: &mut Output, ev: InputEvent) -> Result<(), String> {
    if a.closing_deadline.is_some() {
        return Ok(());
    }
    if ev == InputEvent::Close {
        // Släpp nedtryckta tangenter/knappar och begär en artig nedkoppling.
        let released = a.db.release_all();
        send_input_events(a, framed, &released)?;
        match a.stage.graceful_shutdown() {
            Ok(outputs) => {
                for output in outputs {
                    if let ActiveStageOutput::ResponseFrame(frame) = output {
                        write_frame(framed, &frame)?;
                    }
                }
            }
            Err(e) => eprintln!("remotish-rdp: kunde inte begära nedkoppling: {e}"),
        }
        a.closing_deadline = Some(Instant::now() + CLOSE_GRACE);
        return Ok(());
    }
    match ev {
        InputEvent::Resize { width, height, scale } => {
            a.pending_resize = Some((width, height, scale));
            return try_resize(a, framed, out);
        }
        InputEvent::Clipboard(text) => return offer_clipboard(a, framed, text),
        InputEvent::ClipboardFiles(paths) => return offer_files(a, framed, out, &paths),
        _ => {}
    }
    let Some(op) = input_operation(a, ev) else {
        return Ok(());
    };
    let events = a.db.apply([op]);
    send_input_events(a, framed, &events)
}

type ClipMessages = ironrdp_cliprdr::CliprdrSvcMessages<ironrdp_cliprdr::Client>;

/// Kör en åtgärd på urklippskanalen och skickar det den ger till servern. Fel på kanalen
/// loggas men avslutar inte sessionen.
fn cliprdr_send(
    a: &mut Active,
    framed: &mut TlsFramed,
    what: &str,
    f: impl FnOnce(&mut CliprdrClient) -> ironrdp_pdu::PduResult<ClipMessages>,
) -> Result<(), String> {
    let Some(c) = a.stage.get_svc_processor_mut::<CliprdrClient>() else {
        return Ok(());
    };
    let messages = match f(c) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("remotish-rdp: urklipp ({what}): {e}");
            return Ok(());
        }
    };
    match a.stage.process_svc_processor_messages(messages) {
        Ok(frame) => write_frame(framed, &frame),
        Err(e) => {
            eprintln!("remotish-rdp: urklipp ({what}): {e}");
            Ok(())
        }
    }
}

/// Lokalt urklipp från appen: erbjuds servern direkt om kanalen är klar, annars när den blir det.
fn offer_clipboard(a: &mut Active, framed: &mut TlsFramed, text: String) -> Result<(), String> {
    let Some(clip) = &mut a.clip else {
        return Ok(());
    };
    let formats = clipboard::local_formats(Some(&text));
    clip.local = Some(text);
    clip.offered_files = None;
    let ready = a
        .stage
        .get_svc_processor::<CliprdrClient>()
        .is_some_and(CliprdrClient::is_ready);
    if ready {
        cliprdr_send(a, framed, "formatlista", |c| c.initiate_copy(&formats))?;
    }
    Ok(())
}

/// Lokalt kopierade filer och mappar från appen: fillistan erbjuds servern direkt om kanalen är
/// klar, annars när den blir det. Innehållet läses först när servern begär det.
fn offer_files(a: &mut Active, framed: &mut TlsFramed, out: &mut Output, paths: &[String]) -> Result<(), String> {
    let Some(clip) = &mut a.clip else {
        return Ok(());
    };
    let (list, sources) = clipboard::collect_files(paths);
    if list.is_empty() {
        return Ok(());
    }
    clip.local = None;
    clip.offered_files = Some(list.clone());
    clip.files.set(sources);
    send_file_list(a, framed, out, list)
}

/// Skickar fillistan (FormatList med `FileGroupDescriptorW`) om kanalen är klar. Har servern
/// stängt av filkopiering via urklipp sägs det i statusraden.
fn send_file_list(a: &mut Active, framed: &mut TlsFramed, out: &mut Output, list: Vec<FileDescriptor>) -> Result<(), String> {
    let Some(c) = a.stage.get_svc_processor_mut::<CliprdrClient>() else {
        return Ok(());
    };
    if !c.is_ready() {
        return Ok(());
    }
    let messages = match c.initiate_file_copy(list) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("remotish-rdp: urklipp (fillista): {e}");
            return out
                .status("Servern tar inte emot filer via urklipp (filkopiering är avstängd för sessionen)")
                .map_err(|e| io_err("Kunde inte skriva till stdout", e));
        }
    };
    match a.stage.process_svc_processor_messages(messages) {
        Ok(frame) => write_frame(framed, &frame),
        Err(e) => {
            eprintln!("remotish-rdp: urklipp (fillista): {e}");
            Ok(())
        }
    }
}

/// Svarar på det som hänt på urklippskanalen under senaste behandlingen.
fn handle_clipboard(a: &mut Active, framed: &mut TlsFramed, out: &mut Output) -> Result<(), String> {
    let Some(events) = a.clip.as_ref().map(|c| c.queue.drain()) else {
        return Ok(());
    };
    if a.clip.as_ref().is_some_and(|c| c.swept.elapsed() >= CLIP_SWEEP_INTERVAL) {
        if let Some(c) = &mut a.clip {
            c.swept = Instant::now();
        }
        let ready = a.stage.get_svc_processor::<CliprdrClient>().is_some_and(CliprdrClient::is_ready);
        if ready {
            cliprdr_send(a, framed, "tidsgränser", CliprdrClient::drive_timeouts)?;
        }
    }
    for ev in events {
        let Some(clip) = &mut a.clip else {
            return Ok(());
        };
        match ev {
            ClipEvent::RequestFormatList => {
                if let Some(list) = clip.offered_files.clone() {
                    send_file_list(a, framed, out, list)?;
                } else {
                    let formats = clipboard::local_formats(clip.local.as_deref());
                    cliprdr_send(a, framed, "formatlista", |c| c.initiate_copy(&formats))?;
                }
            }
            ClipEvent::FileContents(request) => {
                let response = clip.files.respond(&request);
                cliprdr_send(a, framed, "filinnehåll", |c| c.submit_file_contents(response))?;
            }
            ClipEvent::Lock(id) => clip.files.lock(id),
            ClipEvent::Unlock(id) => clip.files.unlock(id),
            ClipEvent::RemoteCopy(formats) => {
                // Fjärrsidan kopierade: hämta texten direkt så att appen kan lägga den i
                // Windows urklipp.
                if let Some(format) = clipboard::wanted_format(&formats) {
                    clip.requested.push_back(format);
                    cliprdr_send(a, framed, "hämta data", |c| c.initiate_paste(format))?;
                }
            }
            ClipEvent::DataRequest(format) => {
                let response = clipboard::data_response(clip.local.as_deref(), format);
                cliprdr_send(a, framed, "skicka data", |c| c.submit_format_data(response))?;
            }
            ClipEvent::DataResponse(data) => {
                let format = clip.requested.pop_front();
                if let (Some(format), Some(data)) = (format, data) {
                    let text = clipboard::decode_text(format, &data);
                    out.clipboard(&text)
                        .map_err(|e| io_err("Kunde inte skriva till stdout", e))?;
                }
            }
        }
    }
    Ok(())
}

/// Begär en ny skrivbordsstorlek via Display Control när kanalen är redo. Servern svarar med
/// deaktivering–återaktivering i den nya storleken (se [`reactivate`]).
fn try_resize(a: &mut Active, framed: &mut TlsFramed, out: &mut Output) -> Result<(), String> {
    let Some((width, height, scale)) = a.pending_resize else {
        return Ok(());
    };
    let (w, h) = MonitorLayoutEntry::adjust_display_size(u32::from(width), u32::from(height));
    if w == u32::from(a.image.width()) && h == u32::from(a.image.height()) {
        a.pending_resize = None;
        return Ok(());
    }
    let unsupported = |out: &mut Output| {
        out.resize_unsupported(width, height)
            .map_err(|e| io_err("Kunde inte skriva till stdout", e))
    };
    if !a.display_control {
        a.pending_resize = None;
        return unsupported(out);
    }
    match a.stage.display_control_ready() {
        Some(true) => {
            a.pending_resize = None;
            let scale = (100..=500).contains(&scale).then_some(u32::from(scale));
            match a.stage.encode_resize(w, h, scale, None) {
                Some(Ok(frame)) => {
                    eprintln!("remotish-rdp: begär ny storlek {w}x{h} (Display Control)");
                    // adjust_display_size håller värdena inom 200..=8192, så de ryms i u16.
                    let (aw, ah) = (u16::try_from(w).unwrap_or(width), u16::try_from(h).unwrap_or(height));
                    a.resize_sent = Some((aw, ah, width, height, Instant::now()));
                    write_frame(framed, &frame)
                }
                Some(Err(e)) => {
                    eprintln!("remotish-rdp: kunde inte koda storleksbyte: {e}");
                    unsupported(out)
                }
                None => Ok(()),
            }
        }
        // Kanalen finns men servern har inte skickat sina förmågor än: vänta en stund.
        Some(false) if a.connected_at.elapsed() < DISPLAY_CONTROL_WAIT => Ok(()),
        _ => {
            a.pending_resize = None;
            eprintln!("remotish-rdp: servern stöder inte Display Control");
            unsupported(out)
        }
    }
}

/// Har servern inte bytt storlek inom rimlig tid efter en Display Control-begäran stöder den det
/// i praktiken inte: appen får veta det (och ansluter om), och kanalen används inte mer.
fn check_resize_answered(a: &mut Active, out: &mut Output) -> Result<(), String> {
    let Some((w, h, width, height, at)) = a.resize_sent else {
        return Ok(());
    };
    if (a.image.width(), a.image.height()) == (w, h) {
        a.resize_sent = None;
    } else if at.elapsed() >= RESIZE_CONFIRM_WAIT {
        eprintln!("remotish-rdp: servern bytte inte storlek efter Display Control-begäran");
        a.resize_sent = None;
        a.display_control = false;
        out.resize_unsupported(width, height)
            .map_err(|e| io_err("Kunde inte skriva till stdout", e))?;
    }
    Ok(())
}

#[cfg(test)]
mod logoff_tests {
    use super::*;
    use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};

    fn info(code: ProtocolIndependentCode) -> GracefulDisconnectReason {
        GracefulDisconnectReason::Other(ErrorInfo::ProtocolIndependentCode(code).description())
    }

    #[test]
    fn bara_egen_utloggning_stanger_fliken() {
        assert!(is_user_logoff(&info(ProtocolIndependentCode::LogoffByUser)));
        // Frånkopplingar och andras utloggningar ska lämna fliken kvar.
        for code in [
            ProtocolIndependentCode::RpcInitiatedDisconnectByuser,
            ProtocolIndependentCode::RpcInitiatedDisconnect,
            ProtocolIndependentCode::RpcInitiatedLogoff,
            ProtocolIndependentCode::IdleTimeout,
            ProtocolIndependentCode::DisconnectedByOtherconnection,
            ProtocolIndependentCode::ServerShutdown,
        ] {
            assert!(!is_user_logoff(&info(code)), "{code:?}");
        }
        assert!(!is_user_logoff(&GracefulDisconnectReason::UserInitiated));
        assert!(!is_user_logoff(&GracefulDisconnectReason::ServerInitiated));
    }
}

#[cfg(test)]
mod mouse_tests {
    use super::*;
    use ironrdp_pdu::input::fast_path::FastPathInputEvent;
    use ironrdp_pdu::input::mouse_x::PointerXFlags;

    #[test]
    fn bakat_och_framat_blir_utokade_mushandelser() {
        assert_eq!(mouse_button(3), Some(ironrdp_input::MouseButton::X1));
        assert_eq!(mouse_button(4), Some(ironrdp_input::MouseButton::X2));
        assert_eq!(mouse_button(5), None);
        let mut db = ironrdp_input::Database::new();
        let ev = db.apply([Operation::MouseButtonPressed(mouse_button(3).unwrap())]);
        let FastPathInputEvent::MouseEventEx(m) = &ev[0] else { panic!("{ev:?}") };
        assert!(m.flags.contains(PointerXFlags::DOWN | PointerXFlags::BUTTON1));
        let ev = db.apply([Operation::MouseButtonReleased(mouse_button(4).unwrap())]);
        assert!(ev.is_empty(), "framåt var aldrig nedtryckt");
        let ev = db.apply([Operation::MouseButtonPressed(mouse_button(4).unwrap())]);
        let FastPathInputEvent::MouseEventEx(m) = &ev[0] else { panic!("{ev:?}") };
        assert!(m.flags.contains(PointerXFlags::BUTTON2));
    }
}
