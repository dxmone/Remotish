//! Ping: ett ICMP-eko till anslutningens mål, eller till IP-adressen när målet är tomt, med
//! tidsgränsen 5 s. Svaret ger svarstiden och adressen.
//!
//! I Windows skickas ekot med `IcmpSendEcho` (IPv4) eller `Icmp6SendEcho2` (IPv6) ur `iphlpapi.dll`,
//! samma API som .NET:s `Ping` använder; ingen process startas och inga administratörsrättigheter
//! behövs.

use std::net::{IpAddr, ToSocketAddrs};

/// Standardtidsgräns (5 000 ms).
pub const DEFAULT_TIMEOUT_MS: u32 = 5000;

/// Svaret på ett eko.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PingReply {
    /// Adressen som pingades (målet uppslaget).
    pub address: String,
    /// Svarstid i millisekunder.
    pub round_trip_ms: u32,
}

/// Värden som pingas: målet, annars IP-adressen.
/// En port i målet (`värd:port`) tas bort – ICMP har ingen port.
pub fn ping_target(destination: &str, ip_address: Option<&str>) -> Option<String> {
    let d = strip_port(destination.trim());
    if !d.is_empty() {
        return Some(d.to_string());
    }
    ip_address.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn strip_port(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match host.rsplit_once(':') {
        // En kolon: värd:port. Flera kolon: en IPv6-adress utan port.
        Some((h, p)) if !h.contains(':') && p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    }
}

/// Slår upp värden och skickar ett ICMP-eko. `Err` med en svensk text om värden inte svarar.
pub fn ping(host: &str, timeout_ms: u32) -> Result<PingReply, String> {
    let addr = resolve(host)?;
    imp::echo(addr, timeout_ms.max(1)).map(|ms| PingReply { address: addr.to_string(), round_trip_ms: ms })
}

fn resolve(host: &str) -> Result<IpAddr, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ip);
    }
    let addrs: Vec<IpAddr> = (host, 0).to_socket_addrs().map_err(|e| format!("{host} kunde inte slås upp: {e}"))?.map(|a| a.ip()).collect();
    // Som .NET:s Ping: första adressen, IPv4 före IPv6 om båda finns.
    addrs.iter().find(|a| a.is_ipv4()).or(addrs.first()).copied().ok_or_else(|| format!("{host} har ingen adress"))
}

#[cfg(windows)]
mod imp {
    use std::net::IpAddr;
    use windows_sys::Win32::Foundation::{GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        ICMP_ECHO_REPLY, ICMPV6_ECHO_REPLY_LH, Icmp6CreateFile, Icmp6SendEcho2, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET6, SOCKADDR_IN6};

    /// `IP_SUCCESS` i `ICMP_ECHO_REPLY.Status`.
    const IP_SUCCESS: u32 = 0;
    const IP_REQ_TIMED_OUT: u32 = 11010;
    const IP_DEST_HOST_UNREACHABLE: u32 = 11003;

    fn status_text(status: u32) -> String {
        match status {
            IP_REQ_TIMED_OUT => "inget svar inom tidsgränsen".into(),
            IP_DEST_HOST_UNREACHABLE => "värden kan inte nås".into(),
            s => format!("ICMP-status {s}"),
        }
    }

    pub fn echo(addr: IpAddr, timeout_ms: u32) -> Result<u32, String> {
        let data = *b"Remotish ping\0\0\0";
        match addr {
            IpAddr::V4(v4) => {
                // SAFETY: handtaget kontrolleras och stängs; svarsbufferten är stor nog för ett svar
                // med data (ICMP_ECHO_REPLY + data + 8 byte enligt dokumentationen).
                unsafe {
                    let h = IcmpCreateFile();
                    if h == INVALID_HANDLE_VALUE {
                        return Err(format!("IcmpCreateFile misslyckades ({})", GetLastError()));
                    }
                    let mut buf = vec![0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + data.len() + 64];
                    let n = IcmpSendEcho(h, u32::from_ne_bytes(v4.octets()), data.as_ptr().cast(), data.len() as u16, std::ptr::null(), buf.as_mut_ptr().cast(), buf.len() as u32, timeout_ms);
                    let err = GetLastError();
                    IcmpCloseHandle(h);
                    if n == 0 {
                        return Err(status_text(err));
                    }
                    let reply = std::ptr::read_unaligned(buf.as_ptr().cast::<ICMP_ECHO_REPLY>());
                    if reply.Status == IP_SUCCESS { Ok(reply.RoundTripTime) } else { Err(status_text(reply.Status)) }
                }
            }
            IpAddr::V6(v6) => {
                // SAFETY: som ovan; adresserna är giltiga SOCKADDR_IN6 som lever under anropet.
                unsafe {
                    let h = Icmp6CreateFile();
                    if h == INVALID_HANDLE_VALUE {
                        return Err(format!("Icmp6CreateFile misslyckades ({})", GetLastError()));
                    }
                    let mut src: SOCKADDR_IN6 = std::mem::zeroed();
                    src.sin6_family = AF_INET6;
                    let mut dst: SOCKADDR_IN6 = std::mem::zeroed();
                    dst.sin6_family = AF_INET6;
                    dst.sin6_addr.u.Byte = v6.octets();
                    let mut buf = vec![0u8; std::mem::size_of::<ICMPV6_ECHO_REPLY_LH>() + data.len() + 64];
                    let n = Icmp6SendEcho2(
                        h,
                        std::ptr::null_mut(),
                        None,
                        std::ptr::null(),
                        &src,
                        &dst,
                        data.as_ptr().cast(),
                        data.len() as u16,
                        std::ptr::null(),
                        buf.as_mut_ptr().cast(),
                        buf.len() as u32,
                        timeout_ms,
                    );
                    let err = GetLastError();
                    IcmpCloseHandle(h);
                    if n == 0 {
                        return Err(status_text(err));
                    }
                    let reply = std::ptr::read_unaligned(buf.as_ptr().cast::<ICMPV6_ECHO_REPLY_LH>());
                    if reply.Status == IP_SUCCESS { Ok(reply.RoundTripTime) } else { Err(status_text(reply.Status)) }
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn echo(_addr: std::net::IpAddr, _timeout_ms: u32) -> Result<u32, String> {
        Err("Ping stöds bara i Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Målet pingas, annars IP-adressen; porten i målet tas bort.
    #[test]
    fn target_or_ip_address() {
        assert_eq!(ping_target("srv01", Some("10.0.0.5")).as_deref(), Some("srv01"));
        assert_eq!(ping_target("  ", Some("10.0.0.5")).as_deref(), Some("10.0.0.5"));
        assert_eq!(ping_target("", None), None);
        assert_eq!(ping_target("srv01:2222", None).as_deref(), Some("srv01"));
        assert_eq!(ping_target("[::1]:22", None).as_deref(), Some("::1"));
        assert_eq!(ping_target("fe80::1", None).as_deref(), Some("fe80::1"));
    }

    /// Ett riktigt eko till loopback (IcmpSendEcho kräver inga administratörsrättigheter).
    #[cfg(windows)]
    #[test]
    fn ping_loopback() {
        let r = ping("127.0.0.1", 2000).expect("127.0.0.1 svarar");
        assert_eq!(r.address, "127.0.0.1");
        assert!(r.round_trip_ms < 2000);
        // En adress i TEST-NET-1 (RFC 5737) svarar inte.
        assert!(ping("192.0.2.1", 300).is_err());
        assert!(ping("namn.invalid", 300).is_err());
    }
}
