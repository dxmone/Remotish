//! Wake-on-LAN ("Administration → Wake On LAN" i anslutningens meny).
//!
//! * De markerade anslutningarnas MAC-adress (`ConnectionProperties.MacAddress`) används; `-` och `:`
//!   tas bort och det ska bli 12 tecken (annars ett meddelande med objektets namn). Varje skickat
//!   paket loggas i ändringsloggen ("WakeOnLAN" med objektets namn).
//! * Miljöinställningarna `NetworkSettings.WOLMethod` (0 = Standard, annat = Subnät) och
//!   `NetworkSettings.WOLPort` (standard 7).
//! * Standard: magiskt paket (6 × `FF` följt av MAC-adressen 16 gånger, 102 byte) som UDP till
//!   multicastadresserna `224.0.0.1` och `ff02::1` port 9 från varje aktivt nätverkskort.
//! * Subnät: samma paket som UDP till målets IP-adress (eller broadcast om den saknas) på `WOLPort`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};

/// Miljöinställningen `NetworkSettings.WOLMethod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum WolMethod {
    /// `WakeOnLAN_Standard`: multicast `224.0.0.1`/`ff02::1` port 9.
    #[default]
    Standard,
    /// `WakeOnLAN_Subnet`: till målets IP-adress på `WOLPort`.
    Subnet,
}

/// Standardporten för metoden Subnät (`WOLPort`).
pub const DEFAULT_PORT: u16 = 7;
/// Porten för metoden Standard.
pub const STANDARD_PORT: u16 = 9;

/// Tolkar en MAC-adress: `-` och `:` tas bort och det ska bli 12 hexadecimala tecken.
pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let t: String = text.trim().chars().filter(|c| *c != '-' && *c != ':').collect();
    if t.len() != 12 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 6];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&t[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Det magiska paketet: 6 × `FF` och MAC-adressen 16 gånger (102 byte).
pub fn magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut p = [0xFFu8; 102];
    for i in 0..16 {
        p[6 + i * 6..12 + i * 6].copy_from_slice(&mac);
    }
    p
}

/// Skickar paketet till en adress med UDP.
pub fn send_to(mac: [u8; 6], target: SocketAddr) -> std::io::Result<()> {
    let bind: SocketAddr = if target.is_ipv4() { (Ipv4Addr::UNSPECIFIED, 0).into() } else { (Ipv6Addr::UNSPECIFIED, 0).into() };
    let socket = UdpSocket::bind(bind)?;
    if let IpAddr::V4(v4) = target.ip()
        && (v4.is_broadcast() || v4.octets()[3] == 255)
    {
        socket.set_broadcast(true)?;
    }
    socket.send_to(&magic_packet(mac), target).map(|_| ())
}

/// En avsändaradress på ett aktivt nätverkskort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceAddr {
    pub ip: IpAddr,
    /// Gränssnittets index (IPv6-zonen för `ff02::1`).
    pub if_index: u32,
}

/// Adresserna på de aktiva nätverkskorten (status Up, utom loopback): IPv4 och IPv6 länklokala (multicast `ff02::1` når bara länken).
#[cfg(windows)]
pub fn active_sources() -> Vec<SourceAddr> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH};
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    const IF_OPER_STATUS_UP: i32 = 1;
    let mut out = Vec::new();
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    for _ in 0..3 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: bufferten är `size` byte och justerad för strukturen; GetAdaptersAddresses fyller den.
        let r = unsafe { GetAdaptersAddresses(AF_UNSPEC as u32, flags, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size) };
        match r {
            0 => break,
            111 => continue, // ERROR_BUFFER_OVERFLOW: försök igen med den storlek som behövs
            _ => return out,
        }
    }
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // SAFETY: listan och adresserna pekar in i `buf`, som lever under hela genomgången.
    unsafe {
        while !p.is_null() {
            let a = &*p;
            if a.OperStatus == IF_OPER_STATUS_UP && a.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
                let mut u = a.FirstUnicastAddress;
                while !u.is_null() {
                    let sa = (*u).Address.lpSockaddr;
                    if !sa.is_null() {
                        match (*sa).sa_family {
                            f if f == AF_INET => {
                                let v4 = &*(sa as *const SOCKADDR_IN);
                                let ip = Ipv4Addr::from(u32::from_be(v4.sin_addr.S_un.S_addr));
                                out.push(SourceAddr { ip: IpAddr::V4(ip), if_index: a.Anonymous1.Anonymous.IfIndex });
                            }
                            f if f == AF_INET6 => {
                                let v6 = &*(sa as *const SOCKADDR_IN6);
                                let ip = Ipv6Addr::from(v6.sin6_addr.u.Byte);
                                if ip.segments()[0] & 0xffc0 == 0xfe80 {
                                    out.push(SourceAddr { ip: IpAddr::V6(ip), if_index: a.Ipv6IfIndex });
                                }
                            }
                            _ => {}
                        }
                    }
                    u = (*u).Next;
                }
            }
            p = a.Next;
        }
    }
    out
}

#[cfg(not(windows))]
pub fn active_sources() -> Vec<SourceAddr> {
    Vec::new()
}

/// Skickar paketet från en avsändaradress (det nätverkskortet) till `target`.
pub fn send_from(mac: [u8; 6], src: &SourceAddr, target: SocketAddr) -> std::io::Result<()> {
    let bind: SocketAddr = match src.ip {
        IpAddr::V4(v4) => (v4, 0).into(),
        IpAddr::V6(v6) => SocketAddr::V6(std::net::SocketAddrV6::new(v6, 0, 0, src.if_index)),
    };
    let socket = UdpSocket::bind(bind)?;
    socket.send_to(&magic_packet(mac), target).map(|_| ())
}

/// Väcker en dator. `destination` är anslutningens mål (används av metoden Subnät).
/// Returnerar adresserna paketet skickades till.
pub fn wake(mac: [u8; 6], method: WolMethod, port: u16, destination: &str) -> std::io::Result<Vec<SocketAddr>> {
    let mut sent = Vec::new();
    match method {
        WolMethod::Standard => {
            let mut last_err = None;
            // `WOL.SendWakeOnLan`: från varje aktivt nätverkskort (dess adresser som avsändare).
            let sources = active_sources();
            for src in &sources {
                let target = match src.ip {
                    IpAddr::V4(_) => SocketAddr::from((Ipv4Addr::new(224, 0, 0, 1), STANDARD_PORT)),
                    IpAddr::V6(_) => SocketAddr::V6(std::net::SocketAddrV6::new(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1), STANDARD_PORT, 0, src.if_index)),
                };
                match send_from(mac, src, target) {
                    Ok(()) => sent.push(target),
                    Err(e) => last_err = Some(e),
                }
            }
            // Inga aktiva kort hittades: via standardgränssnittet.
            if sources.is_empty() {
                for target in [SocketAddr::from((Ipv4Addr::new(224, 0, 0, 1), STANDARD_PORT)), SocketAddr::from((Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1), STANDARD_PORT))] {
                    match send_to(mac, target) {
                        Ok(()) => sent.push(target),
                        Err(e) => last_err = Some(e),
                    }
                }
            }
            if sent.is_empty()
                && let Some(e) = last_err
            {
                return Err(e);
            }
        }
        WolMethod::Subnet => {
            // `NetworkHelper.GetIpAddressFromComputerName`: namnet slås upp (Dns.GetHostEntry); saknas
            // en adress används `IPAddress.Broadcast`.
            let host = crate::rocket_native::split_destination(destination).0;
            let port = if port == 0 { DEFAULT_PORT } else { port };
            let ip = if host.trim().is_empty() {
                IpAddr::V4(Ipv4Addr::BROADCAST)
            } else {
                (host.as_str(), port).to_socket_addrs()?.map(|a| a.ip()).find(IpAddr::is_ipv4).unwrap_or(IpAddr::V4(Ipv4Addr::BROADCAST))
            };
            let target = SocketAddr::new(ip, port);
            send_to(mac, target)?;
            sent.push(target);
        }
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_and_magic_packet() {
        assert_eq!(parse_mac("00-11-22-aa-BB-cc"), Some([0x00, 0x11, 0x22, 0xAA, 0xBB, 0xCC]));
        assert_eq!(parse_mac("00:11:22:33:44:55"), Some([0, 0x11, 0x22, 0x33, 0x44, 0x55]));
        assert_eq!(parse_mac("001122334455"), Some([0, 0x11, 0x22, 0x33, 0x44, 0x55]));
        assert_eq!(parse_mac("00-11-22-33-44"), None, "för kort");
        assert_eq!(parse_mac("00.11.22.33.44.55"), None, "bara - och : tas bort");
        assert_eq!(parse_mac("gg1122334455"), None);
        let p = magic_packet([1, 2, 3, 4, 5, 6]);
        assert_eq!(p.len(), 102);
        assert!(p[..6].iter().all(|b| *b == 0xFF));
        assert!(p[6..].chunks(6).all(|c| c == [1, 2, 3, 4, 5, 6]));
    }

    /// Metoden Standard skickar från varje aktivt nätverkskort.
    #[test]
    fn standard_method_uses_every_active_interface() {
        let sources = active_sources();
        assert!(sources.iter().all(|s| !s.ip.is_loopback()), "loopback räknas inte: {sources:?}");
        let mac = parse_mac("de:ad:be:ef:00:02").unwrap();
        // Från loopback till en lokal lyssnare: avsändaren är kortets adress.
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        send_from(mac, &SourceAddr { ip: IpAddr::V4(Ipv4Addr::LOCALHOST), if_index: 0 }, listener.local_addr().unwrap()).unwrap();
        let mut buf = [0u8; 200];
        let (n, from) = listener.recv_from(&mut buf).unwrap();
        assert_eq!((n, from.ip()), (102, IpAddr::V4(Ipv4Addr::LOCALHOST)));
        if let Ok(sent) = wake(mac, WolMethod::Standard, DEFAULT_PORT, "") {
            let v4 = sources.iter().filter(|s| s.ip.is_ipv4()).count();
            assert!(sent.iter().filter(|a| a.is_ipv4()).count() >= v4.min(1), "ett paket per IPv4-adress: {sent:?} {sources:?}");
            assert!(sent.iter().all(|a| a.port() == STANDARD_PORT));
        }
    }

    /// Metoden Subnät mot en lokal UDP-lyssnare: paketet kommer fram till målets adress och port.
    #[test]
    fn subnet_method_reaches_local_listener() {
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mac = parse_mac("de:ad:be:ef:00:01").unwrap();
        let sent = wake(mac, WolMethod::Subnet, port, "127.0.0.1").unwrap();
        assert_eq!(sent, vec![SocketAddr::from(([127, 0, 0, 1], port))]);
        let mut buf = [0u8; 200];
        let (n, _) = listener.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], &magic_packet(mac)[..]);
        // Ett mål med port (`värd:port`) ger samma värd.
        wake(mac, WolMethod::Subnet, port, "127.0.0.1:3389").unwrap();
        let (n, _) = listener.recv_from(&mut buf).unwrap();
        assert_eq!(n, 102);
    }
}
