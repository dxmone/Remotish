//! SSH1 (protokoll 1.5), för äldre utrustning: RSA-nyckelutbyte med värd- och
//! servernyckel, 3DES (tre CBC-pass "inner CBC") eller Blowfish (CBC med SSH1:s byteordning),
//! inloggning med lösenord eller RSA-nyckel (utmaning + MD5), pseudoterminal och skal.
//!
//! **SSH1 är osäkert** (CRC-32 i stället för MAC, kända attacker mot protokollet) och används bara
//! mot gammal utrustning som saknar SSH2. Sessionen skriver en varning i terminalen och statusraden.
//!
//! Värdnyckeln kontrolleras som för SSH2 (kända värdar och dialogen), sparad som
//! `ssh1-rsa <e:n i hex>` med fingeravtrycket MD5 av n||e (som OpenSSH visade för RSA1-nycklar).

use crate::known_hosts::{Lookup, lookup, save};
use crate::{ConnectParams, Prompt, PromptAnswer, SessionCommand, SessionEvent, SessionIo};
use num_bigint::BigUint;
use ring::rand::{SecureRandom, SystemRandom};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MSG_DISCONNECT: u8 = 1;
const SMSG_PUBLIC_KEY: u8 = 2;
const CMSG_SESSION_KEY: u8 = 3;
const CMSG_USER: u8 = 4;
const CMSG_AUTH_RSA: u8 = 6;
const SMSG_AUTH_RSA_CHALLENGE: u8 = 7;
const CMSG_AUTH_RSA_RESPONSE: u8 = 8;
const CMSG_AUTH_PASSWORD: u8 = 9;
const CMSG_REQUEST_PTY: u8 = 10;
const CMSG_WINDOW_SIZE: u8 = 11;
const CMSG_EXEC_SHELL: u8 = 12;
const SMSG_SUCCESS: u8 = 14;
const SMSG_FAILURE: u8 = 15;
const CMSG_STDIN_DATA: u8 = 16;
const SMSG_STDOUT_DATA: u8 = 17;
const SMSG_STDERR_DATA: u8 = 18;
const SMSG_EXITSTATUS: u8 = 20;
const CMSG_EXIT_CONFIRMATION: u8 = 33;
const MSG_IGNORE: u8 = 32;
const MSG_DEBUG: u8 = 36;

pub const CIPHER_3DES: u8 = 3;
pub const CIPHER_BLOWFISH: u8 = 6;

/// Varningen som visas när en SSH1-session öppnas.
pub const INSECURE_WARNING: &str = "SSH1 är osäkert (ingen riktig integritetskontroll, kända attacker). Använd SSH2 om servern klarar det.";

/// SSH1:s CRC-32: polynom 0xEDB88320 men utan för- och efterinvertering (startvärde 0), som
/// `ssh_crc32` i OpenSSH.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    crc
}

/// En SSH1-mpint: `uint16 antal bitar`, sedan talet (big-endian).
fn put_mp(out: &mut Vec<u8>, n: &BigUint) {
    out.extend_from_slice(&(n.bits() as u16).to_be_bytes());
    out.extend_from_slice(&n.to_bytes_be());
}

fn put_string(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s);
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        if self.0.len() < n {
            return Err("SSH1: för kort paket".into());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap_or_default()))
    }
    fn mp(&mut self) -> Result<BigUint, String> {
        let bits = u16::from_be_bytes(self.take(2)?.try_into().unwrap_or_default()) as usize;
        Ok(BigUint::from_bytes_be(self.take(bits.div_ceil(8))?))
    }
    fn string(&mut self) -> Result<Vec<u8>, String> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
}

/// PKCS #1 v1.5 typ 2 (kryptering) med `len` = modulens längd i bytes.
fn pad_type2(data: &[u8], len: usize, rng: &SystemRandom) -> Result<Vec<u8>, String> {
    if data.len() + 11 > len {
        return Err("SSH1: nyckeln är för kort för sessionsnyckeln".into());
    }
    let mut out = vec![0u8, 2];
    let mut filler = vec![0u8; len - data.len() - 3];
    rng.fill(&mut filler).map_err(|_| "slumptal")?;
    for b in &mut filler {
        while *b == 0 {
            let mut one = [0u8; 1];
            rng.fill(&mut one).map_err(|_| "slumptal")?;
            *b = one[0];
        }
    }
    out.extend(filler);
    out.push(0);
    out.extend_from_slice(data);
    Ok(out)
}

/// Tar bort PKCS #1 v1.5 typ 2 (dekrypterad RSA-utmaning).
fn unpad_type2(block: &[u8]) -> Option<&[u8]> {
    let b = block.strip_prefix(&[2u8][..]).or_else(|| block.strip_prefix(&[0u8, 2][..]))?;
    let zero = b.iter().position(|x| *x == 0)?;
    Some(&b[zero + 1..])
}

fn rsa_encrypt(data: &[u8], e: &BigUint, n: &BigUint, rng: &SystemRandom) -> Result<BigUint, String> {
    let len = n.bits().div_ceil(8) as usize;
    let m = BigUint::from_bytes_be(&pad_type2(data, len, rng)?);
    Ok(m.modpow(e, n))
}

/// SSH1:s krypteringar. 3DES: tre CBC-pass (kryptera K1, dekryptera K2, kryptera K3) med egna IV;
/// Blowfish: CBC där varje 32-bitarsord vänds (den ursprungliga implementationens byteordning).
enum Cipher {
    None,
    TripleDes { k: Box<[des::Des; 3]>, iv: [[u8; 8]; 3] },
    Blowfish { k: Box<blowfish::Blowfish>, iv: [u8; 8] },
}

fn swap_words(b: &mut [u8; 8]) {
    b[..4].reverse();
    b[4..].reverse();
}

impl Cipher {
    fn new(kind: u8, key: &[u8; 32]) -> Result<Self, String> {
        use des::cipher::{Array, KeyInit};
        Ok(match kind {
            CIPHER_3DES => {
                let k = |i: usize| des::Des::new(&Array::from(<[u8; 8]>::try_from(&key[i * 8..i * 8 + 8]).unwrap_or_default()));
                Cipher::TripleDes { k: Box::new([k(0), k(1), k(2)]), iv: [[0; 8]; 3] }
            }
            CIPHER_BLOWFISH => Cipher::Blowfish { k: Box::new(blowfish::Blowfish::new_from_slice(key).map_err(|_| "Blowfish-nyckel")?), iv: [0; 8] },
            other => return Err(format!("SSH1: chiffer {other} stöds inte")),
        })
    }

    fn cbc_encrypt<C: des::cipher::BlockCipherEncrypt<BlockSize = des::cipher::consts::U8>>(c: &C, iv: &mut [u8; 8], data: &mut [u8], swap: bool) {
        for block in data.as_chunks_mut::<8>().0 {
            let mut b: [u8; 8] = *block;
            if swap {
                swap_words(&mut b);
            }
            for i in 0..8 {
                b[i] ^= iv[i];
            }
            let mut arr = des::cipher::Array::from(b);
            c.encrypt_block(&mut arr);
            *iv = arr.into();
            let mut out = *iv;
            if swap {
                swap_words(&mut out);
            }
            *block = out;
        }
    }

    fn cbc_decrypt<C: des::cipher::BlockCipherDecrypt<BlockSize = des::cipher::consts::U8>>(c: &C, iv: &mut [u8; 8], data: &mut [u8], swap: bool) {
        for block in data.as_chunks_mut::<8>().0 {
            let mut input: [u8; 8] = *block;
            if swap {
                swap_words(&mut input);
            }
            let mut arr = des::cipher::Array::from(input);
            c.decrypt_block(&mut arr);
            let mut out: [u8; 8] = arr.into();
            for i in 0..8 {
                out[i] ^= iv[i];
            }
            *iv = input;
            if swap {
                swap_words(&mut out);
            }
            *block = out;
        }
    }

    fn encrypt(&mut self, data: &mut [u8]) {
        match self {
            Cipher::None => {}
            Cipher::TripleDes { k, iv } => {
                let [a, b, c] = iv;
                Self::cbc_encrypt(&k[0], a, data, false);
                Self::cbc_decrypt(&k[1], b, data, false);
                Self::cbc_encrypt(&k[2], c, data, false);
            }
            Cipher::Blowfish { k, iv } => Self::cbc_encrypt(k.as_ref(), iv, data, true),
        }
    }

    fn decrypt(&mut self, data: &mut [u8]) {
        match self {
            Cipher::None => {}
            Cipher::TripleDes { k, iv } => {
                let [a, b, c] = iv;
                Self::cbc_decrypt(&k[2], c, data, false);
                Self::cbc_encrypt(&k[1], b, data, false);
                Self::cbc_decrypt(&k[0], a, data, false);
            }
            Cipher::Blowfish { k, iv } => Self::cbc_decrypt(k.as_ref(), iv, data, true),
        }
    }
}

/// Paketlagret: `uint32 längd`, 1–8 bytes utfyllnad, typ, data, CRC-32 (allt utom längden krypterat).
pub struct Transport<S> {
    stream: S,
    send: Cipher,
    recv: Cipher,
    rng: SystemRandom,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Transport<S> {
    fn new(stream: S) -> Self {
        Self { stream, send: Cipher::None, recv: Cipher::None, rng: SystemRandom::new() }
    }

    async fn send(&mut self, kind: u8, data: &[u8]) -> Result<(), String> {
        let len = 1 + data.len() + 4;
        let pad = 8 - (len % 8);
        let mut body = vec![0u8; pad];
        if !matches!(self.send, Cipher::None) {
            self.rng.fill(&mut body).map_err(|_| "slumptal")?;
        }
        body.push(kind);
        body.extend_from_slice(data);
        let crc = crc32(&body);
        body.extend_from_slice(&crc.to_be_bytes());
        self.send.encrypt(&mut body);
        let mut out = (len as u32).to_be_bytes().to_vec();
        out.extend(body);
        self.stream.write_all(&out).await.map_err(|e| format!("SSH1: {e}"))
    }

    /// Nästa paket (IGNORE och DEBUG hoppas över). DISCONNECT ger ett fel med serverns skäl.
    async fn recv(&mut self) -> Result<(u8, Vec<u8>), String> {
        loop {
            let mut l = [0u8; 4];
            self.stream.read_exact(&mut l).await.map_err(|e| format!("SSH1: anslutningen stängdes ({e})"))?;
            let len = u32::from_be_bytes(l) as usize;
            if !(5..=262_144).contains(&len) {
                return Err(format!("SSH1: ogiltig paketlängd {len}"));
            }
            let pad = 8 - (len % 8);
            let mut body = vec![0u8; pad + len];
            self.stream.read_exact(&mut body).await.map_err(|e| format!("SSH1: {e}"))?;
            self.recv.decrypt(&mut body);
            let (payload, crc) = body.split_at(body.len() - 4);
            if crc32(payload) != u32::from_be_bytes(crc.try_into().unwrap_or_default()) {
                return Err("SSH1: fel kontrollsumma (CRC-32) – fel nyckel eller förvanskad ström".into());
            }
            let kind = payload[pad];
            let data = payload[pad + 1..].to_vec();
            match kind {
                MSG_IGNORE | MSG_DEBUG => continue,
                MSG_DISCONNECT => {
                    let reason = Reader(&data).string().map(|s| String::from_utf8_lossy(&s).into_owned()).unwrap_or_default();
                    return Err(format!("SSH1-servern kopplade ner: {reason}"));
                }
                _ => return Ok((kind, data)),
            }
        }
    }
}

/// Fingeravtrycket för en SSH1-värdnyckel (MD5 av n||e, som OpenSSH visade).
pub fn fingerprint(e: &BigUint, n: &BigUint) -> String {
    let mut d = n.to_bytes_be();
    d.extend(e.to_bytes_be());
    let h = md5::compute(&d);
    format!("MD5:{}", h.0.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"))
}

/// Raden i kända värdar: `ssh1-rsa e:n` (hex).
pub fn known_hosts_key(e: &BigUint, n: &BigUint) -> String {
    format!("ssh1-rsa {}:{}", e.to_str_radix(16), n.to_str_radix(16))
}

/// Raden i serverns `authorized_keys` (SSH1-format `bitar e n`, decimalt) för en RSA-nyckel.
pub fn authorized_keys_line(e: &[u8], n: &[u8], comment: &str) -> String {
    let (e, n) = (BigUint::from_bytes_be(e), BigUint::from_bytes_be(n));
    format!("{} {} {} {comment}", n.bits(), e, n)
}

fn cipher_choice(s: &remotish_core::ConnectionSettings, mask: u32) -> Result<u8, String> {
    let wanted: Vec<String> = s.ssh.ciphers.iter().map(|c| c.trim().to_ascii_lowercase()).filter(|c| !c.is_empty()).collect();
    let wanted = if wanted.is_empty() { vec!["3des".to_string(), "blowfish".to_string()] } else { wanted };
    for w in &wanted {
        let c = match w.as_str() {
            "3des" | "3des-cbc" | "triple-des" => CIPHER_3DES,
            "blowfish" | "blowfish-cbc" => CIPHER_BLOWFISH,
            other => return Err(format!("Okänt SSH1-chiffer: {other} (3des eller blowfish)")),
        };
        if mask & (1 << c) != 0 {
            return Ok(c);
        }
    }
    Err(format!("SSH1-servern stöder inget av chiffren {}", wanted.join(", ")))
}

pub(crate) async fn run(params: ConnectParams, mut io: SessionIo) -> Result<(), String> {
    let s = &params.settings;
    let hooks = params.hooks.clone();
    let port = s.effective_port().unwrap_or(22);
    let user = s.username.clone().filter(|u| !u.is_empty()).ok_or_else(|| format!("Användarnamn saknas för {}", s.host))?;
    io.status(format!("Ansluter till {}:{port} med SSH1…", s.host));
    let _ = io.events.send(SessionEvent::Data(format!("\x1b[1;31m*** {INSECURE_WARNING} ***\x1b[0m\r\n").into_bytes()));
    hooks.trace(&io.events, format!("Ansluter till {}:{port} (SSH1)", s.host));
    let stream = crate::proxy::connect(&s.host, port, s.proxy.as_ref(), crate::proxy::proxy_password(s.proxy.as_ref()).as_deref()).await?;
    stream.set_nodelay(true).ok();
    hooks.stats.update(|i| {
        i.protocol = "SSH1".into();
        i.remote_address = format!("{}:{port}", s.host);
    });
    let mut stream = crate::Counting { inner: stream, stats: hooks.stats.clone() };

    // Versionsraden.
    let mut ident = Vec::new();
    let read_line = async {
        loop {
            let mut b = [0u8; 1];
            stream.read_exact(&mut b).await.map_err(|e| format!("SSH1: {e}"))?;
            if b[0] == b'\n' {
                break;
            }
            ident.push(b[0]);
            if ident.len() > 255 {
                return Err("SSH1: för lång versionsrad".to_string());
            }
        }
        Ok::<_, String>(())
    };
    tokio::time::timeout(Duration::from_secs(20), read_line).await.map_err(|_| "SSH1-servern svarade inte".to_string())??;
    let ident = String::from_utf8_lossy(&ident).trim().to_string();
    hooks.trace(&io.events, format!("Serverns version: {ident}"));
    if !(ident.starts_with("SSH-1.5-") || ident.starts_with("SSH-1.99-")) {
        return Err(format!("Servern talar inte SSH1 ({ident})"));
    }
    stream.write_all(b"SSH-1.5-Remotish\n").await.map_err(|e| e.to_string())?;
    let mut t = Transport::new(stream);

    // Serverns nycklar och sessionsnyckeln.
    let (kind, data) = t.recv().await?;
    if kind != SMSG_PUBLIC_KEY {
        return Err(format!("SSH1: väntade servernyckel, fick {kind}"));
    }
    let mut r = Reader(&data);
    let cookie = r.take(8)?.to_vec();
    let _server_bits = r.u32()?;
    let (server_e, server_n) = (r.mp()?, r.mp()?);
    let _host_bits = r.u32()?;
    let (host_e, host_n) = (r.mp()?, r.mp()?);
    let _flags = r.u32()?;
    let ciphers = r.u32()?;
    let auths = r.u32()?;
    let fp = fingerprint(&host_e, &host_n);
    hooks.trace(&io.events, format!("Värdnyckel RSA1 {} bitar {fp}, servernyckel {} bitar", host_n.bits(), server_n.bits()));

    // Värdnyckeln: kända värdar och dialogen, som för SSH2.
    let key_line = known_hosts_key(&host_e, &host_n);
    let found = lookup(&params.known_hosts, &s.host, port, &key_line).map_err(|e| format!("Kunde inte läsa kända värdar: {e}"))?;
    if found != Lookup::Known {
        let changed = matches!(found, Lookup::Mismatch { .. });
        let prompt = Prompt::HostKey { host: s.host.clone(), port, key_type: "ssh1-rsa (SSH1)".into(), fingerprint: fp.clone(), changed, saved_fingerprint: None };
        match hooks.ask(prompt).await.unwrap_or(if changed { PromptAnswer::Cancel } else { PromptAnswer::AcceptAndSave }) {
            PromptAnswer::AcceptAndSave => {
                save(&params.known_hosts, &s.host, port, &key_line).map_err(|e| format!("Kunde inte spara värdnyckeln: {e}"))?;
                io.status(format!("Ny värdnyckel sparad för {}: {fp}", s.host));
            }
            PromptAnswer::AcceptOnce => {}
            _ => return Err(if changed { format!("Värdnyckeln för {}:{port} har ändrats ({fp}). Anslutningen avbröts.", s.host) } else { format!("Värdnyckeln för {}:{port} godtogs inte ({fp})", s.host) }),
        }
    }

    let mut sid_input = host_n.to_bytes_be();
    sid_input.extend(server_n.to_bytes_be());
    sid_input.extend(&cookie);
    let session_id = md5::compute(&sid_input).0;
    let mut session_key = [0u8; 32];
    t.rng.fill(&mut session_key).map_err(|_| "slumptal")?;
    let mut xored = session_key;
    for i in 0..16 {
        xored[i] ^= session_id[i];
    }
    let (small, large) = if server_n < host_n { ((&server_e, &server_n), (&host_e, &host_n)) } else { ((&host_e, &host_n), (&server_e, &server_n)) };
    let inner = rsa_encrypt(&xored, small.0, small.1, &t.rng)?;
    let encrypted = rsa_encrypt(&inner.to_bytes_be(), large.0, large.1, &t.rng)?;
    let cipher = cipher_choice(s, ciphers)?;
    let cipher_name = if cipher == CIPHER_3DES { "3des" } else { "blowfish" };
    let mut msg = vec![cipher];
    msg.extend_from_slice(&cookie);
    put_mp(&mut msg, &encrypted);
    msg.extend_from_slice(&0u32.to_be_bytes());
    t.send(CMSG_SESSION_KEY, &msg).await?;
    t.send = Cipher::new(cipher, &session_key)?;
    t.recv = Cipher::new(cipher, &session_key)?;
    let (kind, _) = t.recv().await?;
    if kind != SMSG_SUCCESS {
        return Err("SSH1: servern godtog inte sessionsnyckeln".into());
    }
    hooks.trace(&io.events, format!("Chiffer: {cipher_name} (SSH1, CRC-32)"));
    hooks.stats.update(|i| {
        i.server_ident = Some(ident.clone());
        i.kex = Some("RSA (SSH1)".into());
        i.host_key_algorithm = Some(format!("rsa1 {}", host_n.bits()));
        i.host_key_fingerprint = Some(fp.clone());
        i.cipher = Some(cipher_name.into());
        i.mac_client = Some("CRC-32 (ingen MAC)".into());
        i.mac_server = Some("CRC-32 (ingen MAC)".into());
    });

    // Inloggning.
    let mut name = Vec::new();
    put_string(&mut name, user.as_bytes());
    t.send(CMSG_USER, &name).await?;
    let (mut kind, _) = t.recv().await?;
    let mut method = "none";
    if kind == SMSG_FAILURE && auths & (1 << 2) != 0 {
        // RSA (auth-typ 2) med nyckelfilen.
        if let Some(path) = s.identity_file.as_deref().filter(|p| !p.is_empty()) {
            let key = russh::keys::load_secret_key(path, params.passphrase.as_deref().or(params.password.as_deref())).map_err(|e| format!("Kunde inte läsa nyckeln {path}: {e}"))?;
            let rsa = key.key_data().rsa().ok_or("SSH1 kräver en RSA-nyckel")?;
            let n = BigUint::from_bytes_be(rsa.public().n().as_positive_bytes().unwrap_or_default());
            let d = BigUint::from_bytes_be(rsa.private().d().as_positive_bytes().unwrap_or_default());
            let mut m = Vec::new();
            put_mp(&mut m, &n);
            hooks.trace(&io.events, "Autentisering: RSA");
            t.send(CMSG_AUTH_RSA, &m).await?;
            let (k, data) = t.recv().await?;
            if k == SMSG_AUTH_RSA_CHALLENGE {
                let challenge = Reader(&data).mp()?.modpow(&d, &n);
                let len = n.bits().div_ceil(8) as usize;
                let mut block = challenge.to_bytes_be();
                while block.len() < len {
                    block.insert(0, 0);
                }
                let plain = unpad_type2(&block).ok_or("SSH1: ogiltig RSA-utmaning")?;
                let mut resp = plain.to_vec();
                resp.extend_from_slice(&session_id);
                t.send(CMSG_AUTH_RSA_RESPONSE, &md5::compute(&resp).0).await?;
                kind = t.recv().await?.0;
                if kind == SMSG_SUCCESS {
                    method = "rsa";
                }
            }
        }
    }
    if kind == SMSG_FAILURE && auths & (1 << 3) != 0
        && let Some(password) = params.password.as_deref()
    {
        hooks.trace(&io.events, "Autentisering: password");
        let mut m = Vec::new();
        put_string(&mut m, password.as_bytes());
        t.send(CMSG_AUTH_PASSWORD, &m).await?;
        kind = t.recv().await?.0;
        if kind == SMSG_SUCCESS {
            method = "password";
        }
    }
    if kind != SMSG_SUCCESS {
        return Err("Autentiseringen misslyckades".into());
    }
    hooks.trace(&io.events, format!("Autentiserad ({method})"));
    io.status("Autentiserad");
    hooks.stats.update(|i| {
        i.auth_method = Some(method.into());
        i.connected_at = Some(std::time::SystemTime::now());
    });

    // Pseudoterminal och skal.
    let mut pty = Vec::new();
    put_string(&mut pty, s.terminal.emulation.as_bytes());
    for v in [u32::from(params.rows), u32::from(params.cols), 0, 0] {
        pty.extend_from_slice(&v.to_be_bytes());
    }
    pty.push(0); // TTY_OP_END
    t.send(CMSG_REQUEST_PTY, &pty).await?;
    if t.recv().await?.0 != SMSG_SUCCESS {
        io.status("SSH1-servern gav ingen pseudoterminal");
    }
    t.send(CMSG_EXEC_SHELL, &[]).await?;
    let _ = io.events.send(SessionEvent::Connected);
    // Efter "Ansluten" så att varningen står kvar i statusraden.
    io.status(format!("Ansluten (SSH1, {cipher_name}) – osäkert protokoll"));

    loop {
        tokio::select! {
            pkt = t.recv() => {
                let (kind, data) = pkt?;
                match kind {
                    SMSG_STDOUT_DATA | SMSG_STDERR_DATA => io.data(&Reader(&data).string()?),
                    SMSG_EXITSTATUS => {
                        let code = Reader(&data).u32()?;
                        io.status(format!("Fjärrskalet avslutades ({code})"));
                        let _ = t.send(CMSG_EXIT_CONFIRMATION, &[]).await;
                        return Ok(());
                    }
                    _ => {}
                }
            }
            cmd = io.commands.recv() => match cmd {
                Some(SessionCommand::Input(bytes)) => {
                    let mut m = Vec::new();
                    put_string(&mut m, &bytes);
                    t.send(CMSG_STDIN_DATA, &m).await?;
                }
                Some(SessionCommand::Resize { cols, rows }) => {
                    let mut m = Vec::new();
                    for v in [u32::from(rows), u32::from(cols), 0, 0] {
                        m.extend_from_slice(&v.to_be_bytes());
                    }
                    hooks.trace(&io.events, format!("Fönsterstorlek {cols}x{rows}"));
                    t.send(CMSG_WINDOW_SIZE, &m).await?;
                }
                Some(SessionCommand::Special(_)) => {}
                Some(SessionCommand::Close) | None => {
                    let mut m = Vec::new();
                    put_string(&mut m, "Remotish stängde sessionen".as_bytes());
                    let _ = t.send(MSG_DISCONNECT, &m).await;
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
    fn crc_padding_and_mp() {
        // Utan invertering: standard-CRC-32 av "123456789" är 0xCBF43926, SSH1:s är 0x2DFD2D88.
        assert_eq!(crc32(b"123456789"), 0x2DFD_2D88);
        let mut v = Vec::new();
        put_mp(&mut v, &BigUint::from(0x1_0001u32));
        assert_eq!(v, [0, 17, 1, 0, 1]);
        assert_eq!(Reader(&v).mp().unwrap(), BigUint::from(65537u32));
        let rng = SystemRandom::new();
        let p = pad_type2(b"abc", 32, &rng).unwrap();
        assert_eq!((p.len(), p[0], p[1]), (32, 0, 2));
        assert!(p[2..28].iter().all(|b| *b != 0));
        assert_eq!(unpad_type2(&p), Some(&b"abc"[..]));
    }

    /// 3DES- och Blowfish-krypteringen är sina egna inverser, med kedjan över flera paket.
    #[test]
    fn ciphers_round_trip_across_packets() {
        let key: [u8; 32] = std::array::from_fn(|i| i as u8 * 7 + 1);
        for kind in [CIPHER_3DES, CIPHER_BLOWFISH] {
            let (mut e, mut d) = (Cipher::new(kind, &key).unwrap(), Cipher::new(kind, &key).unwrap());
            for msg in [&b"0123456789abcdef"[..], b"SSH1 paket nummer tva....", b"12345678"] {
                let mut buf = msg[..msg.len() / 8 * 8].to_vec();
                let orig = buf.clone();
                e.encrypt(&mut buf);
                assert_ne!(buf, orig);
                d.decrypt(&mut buf);
                assert_eq!(buf, orig, "chiffer {kind}");
            }
        }
    }

    #[test]
    fn authorized_keys_format() {
        assert_eq!(authorized_keys_line(&[1, 0, 1], &[0xC5], "x"), "8 65537 197 x");
        assert!(fingerprint(&BigUint::from(65537u32), &BigUint::from(197u32)).starts_with("MD5:"));
    }
}
