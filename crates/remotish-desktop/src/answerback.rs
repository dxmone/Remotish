//! Answerback (sessionens terminal-/emuleringsinställningar): svaret på ENQ (0x05) med
//! ersättningskoderna:
//!
//! | Kod | Betydelse |
//! |---|---|
//! | `\a` | IPv6-adressen för det första nätverkskortet på den här datorn |
//! | `\b` | backsteg |
//! | `\c` | datorns namn |
//! | `\e` | escape |
//! | `\i` | IPv4-adressen för det första nätverkskortet |
//! | `\l` | Windows-inloggningsnamnet som Remotish körs som |
//! | `\m` | MAC-adressen för det första nätverkskortet (`01-02-03-04-05-06`) |
//! | `\n` | radmatning (LF) |
//! | `\p` | paus en sekund |
//! | `\r` | vagnretur (CR) |
//! | `\t` | tabb |
//! | `\u` | användarnamnet som loggade in på servern |
//! | `\v` | urklippets innehåll |
//! | `\\` | ett bakstreck |
//!
//! Answerback har inga `%`-variabler. Äldre sparade värden från Remotish konverteras:
//! `%COMPUTERNAME%` → `\c` och `%USERNAME%` → `\l`; övriga `%`-koder skickas som de står.

/// Värden för ersättningarna (hämtas från systemet, eller sätts i tester).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    pub ipv4: String,
    pub ipv6: String,
    pub mac: String,
    pub computer: String,
    pub login: String,
    pub username: String,
    pub clipboard: String,
}

/// En del av svaret: bytes att skicka eller en paus på en sekund (`\p`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Send(Vec<u8>),
    Pause,
}

/// Konverterar Remotishs tidigare `%`-variabler till ersättningskoderna (där det finns en motsvarighet).
pub fn convert_legacy(text: &str) -> String {
    let mut s = text.to_string();
    for (from, to) in [("%COMPUTERNAME%", "\\c"), ("%USERNAME%", "\\l")] {
        // Skiftlägesokänsligt, som Windows miljövariabler.
        while let Some(i) = s.to_ascii_uppercase().find(from) {
            s.replace_range(i..i + from.len(), to);
        }
    }
    s
}

/// Delar upp Answerback-texten i bytes och pauser med ersättningskoderna.
pub fn expand(text: &str, ctx: &Context) -> Vec<Part> {
    let text = convert_legacy(text);
    let mut parts = Vec::new();
    let mut cur = Vec::new();
    let mut chars = text.chars();
    let push_str = |cur: &mut Vec<u8>, s: &str| cur.extend_from_slice(s.as_bytes());
    while let Some(c) = chars.next() {
        if c != '\\' {
            push_str(&mut cur, c.encode_utf8(&mut [0u8; 4]));
            continue;
        }
        match chars.next() {
            Some('a') => push_str(&mut cur, &ctx.ipv6),
            Some('b') => cur.push(0x08),
            Some('c') => push_str(&mut cur, &ctx.computer),
            Some('e') => cur.push(0x1b),
            Some('i') => push_str(&mut cur, &ctx.ipv4),
            Some('l') => push_str(&mut cur, &ctx.login),
            Some('m') => push_str(&mut cur, &ctx.mac),
            Some('n') => cur.push(b'\n'),
            Some('p') => {
                if !cur.is_empty() {
                    parts.push(Part::Send(std::mem::take(&mut cur)));
                }
                parts.push(Part::Pause);
            }
            Some('r') => cur.push(b'\r'),
            Some('t') => cur.push(b'\t'),
            Some('u') => push_str(&mut cur, &ctx.username),
            Some('v') => push_str(&mut cur, &ctx.clipboard),
            Some('\\') => cur.push(b'\\'),
            Some(other) => {
                cur.push(b'\\');
                push_str(&mut cur, other.encode_utf8(&mut [0u8; 4]));
            }
            None => cur.push(b'\\'),
        }
    }
    if !cur.is_empty() {
        parts.push(Part::Send(cur));
    }
    parts
}

/// Hämtar bara de värden som texten använder (nätverkskort och urklipp kan ta tid).
pub fn system_context(text: &str, username: &str) -> Context {
    let text = convert_legacy(text);
    let uses = |code: &str| text.contains(code);
    let mut ctx = Context {
        computer: std::env::var("COMPUTERNAME").unwrap_or_default(),
        login: std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default(),
        username: username.to_string(),
        ..Default::default()
    };
    if uses("\\a") || uses("\\i") || uses("\\m") {
        let a = first_adapter();
        ctx.ipv4 = a.0;
        ctx.ipv6 = a.1;
        ctx.mac = a.2;
    }
    #[cfg(windows)]
    if uses("\\v") {
        ctx.clipboard = clipboard_win::get_clipboard_string().unwrap_or_default();
    }
    ctx
}

/// IPv4, IPv6 och MAC för det första nätverkskortet som är uppkopplat (inte loopback).
#[cfg(windows)]
pub fn first_adapter() -> (String, String, String) {
    use std::net::{Ipv4Addr, Ipv6Addr};
    use windows_sys::Win32::NetworkManagement::IpHelper::{GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH};
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};
    let mut size: u32 = 32 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut ok = false;
    for _ in 0..3 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: bufferten är `size` bytes och 8-bytesjusterad; funktionen fyller den med en länkad lista.
        let r = unsafe { GetAdaptersAddresses(u32::from(AF_UNSPEC), GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size) };
        if r == 0 {
            ok = true;
            break;
        }
        if r != 111 {
            break;
        }
    }
    if !ok {
        return Default::default();
    }
    let mut p = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !p.is_null() {
        // SAFETY: pekarna i listan pekar in i `buf`, som lever under hela loopen.
        let a = unsafe { &*p };
        if a.IfType != 24 && a.OperStatus == 1 && a.PhysicalAddressLength > 0 {
            let mac = a.PhysicalAddress[..a.PhysicalAddressLength as usize].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-");
            let (mut v4, mut v6) = (String::new(), String::new());
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                // SAFETY: som ovan; adressen tolkas efter sin adressfamilj.
                let ua = unsafe { &*u };
                let sa = ua.Address.lpSockaddr;
                if !sa.is_null() {
                    let family = unsafe { (*sa).sa_family };
                    if family == AF_INET && v4.is_empty() {
                        let s = unsafe { &*sa.cast::<SOCKADDR_IN>() };
                        v4 = Ipv4Addr::from(u32::from_be(unsafe { s.sin_addr.S_un.S_addr })).to_string();
                    } else if family == AF_INET6 && v6.is_empty() {
                        let s = unsafe { &*sa.cast::<SOCKADDR_IN6>() };
                        v6 = Ipv6Addr::from(unsafe { s.sin6_addr.u.Byte }).to_string();
                    }
                }
                u = ua.Next;
            }
            if !v4.is_empty() {
                return (v4, v6, mac);
            }
        }
        p = a.Next;
    }
    Default::default()
}

#[cfg(not(windows))]
pub fn first_adapter() -> (String, String, String) {
    Default::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        Context {
            ipv4: "192.0.2.7".into(),
            ipv6: "2001:db8::7".into(),
            mac: "01-02-03-04-05-06".into(),
            computer: "DATOR1".into(),
            login: "anna".into(),
            username: "admin".into(),
            clipboard: "urklipp".into(),
        }
    }

    fn bytes(parts: &[Part]) -> Vec<u8> {
        parts.iter().flat_map(|p| if let Part::Send(b) = p { b.clone() } else { b"<PAUS>".to_vec() }).collect()
    }

    #[test]
    fn answerback_substitutions() {
        // Hjälpfilens exempel: "\i; \m; \l".
        assert_eq!(bytes(&expand("\\i; \\m; \\l", &ctx())), b"192.0.2.7; 01-02-03-04-05-06; anna");
        assert_eq!(bytes(&expand("\\a|\\b|\\c|\\e|\\n|\\r|\\t|\\u|\\v|\\\\|\\x", &ctx())), b"2001:db8::7|\x08|DATOR1|\x1b|\n|\r|\t|admin|urklipp|\\|\\x");
        // \p delar svaret: före pausen, en sekunds paus, efter pausen.
        assert_eq!(expand("A\\pB\\p", &ctx()), vec![Part::Send(b"A".to_vec()), Part::Pause, Part::Send(b"B".to_vec()), Part::Pause]);
        // Inga %-variabler: skickas som de står, utom konverterade äldre värden.
        assert_eq!(bytes(&expand("%S-%H\\r", &ctx())), b"%S-%H\r");
        assert_eq!(convert_legacy("%ComputerName%/%USERNAME%"), "\\c/\\l");
        assert_eq!(bytes(&expand("%COMPUTERNAME%:%USERNAME%", &ctx())), b"DATOR1:anna");
    }

    #[test]
    fn system_values() {
        let c = system_context("\\c \\l \\u \\i \\m", "root");
        assert_eq!(c.username, "root");
        assert_eq!(c.computer, std::env::var("COMPUTERNAME").unwrap_or_default());
        #[cfg(windows)]
        {
            // Testdatorn har ett uppkopplat nätverkskort.
            assert!(c.ipv4.parse::<std::net::Ipv4Addr>().is_ok(), "{c:?}");
            assert!(c.mac.split('-').count() >= 6, "{c:?}");
        }
    }
}
