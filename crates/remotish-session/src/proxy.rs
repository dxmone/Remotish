//! Utgående TCP-anslutningar, direkt eller via en proxy ("brandvägg"):
//! SOCKS4/4a, SOCKS5 (utan och med användarnamn/lösenord) och HTTP CONNECT.

use remotish_core::settings::ProxySettings;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Ansluter till `host:port`, via proxyn om den anges. `password` är proxyns lösenord i klartext.
pub async fn connect(host: &str, port: u16, proxy: Option<&ProxySettings>, password: Option<&str>) -> Result<TcpStream, String> {
    let fut = async {
        match proxy.filter(|p| !p.host.trim().is_empty()) {
            None => TcpStream::connect((host, port)).await.map_err(|e| format!("Anslutningen misslyckades: {e}")),
            Some(p) => {
                let mut s = TcpStream::connect((p.host.as_str(), p.port))
                    .await
                    .map_err(|e| format!("Kunde inte ansluta till proxyn {}:{}: {e}", p.host, p.port))?;
                let user = p.username.as_deref().unwrap_or("");
                match p.kind.to_ascii_lowercase().as_str() {
                    "socks4" | "socks4a" => socks4(&mut s, host, port, user).await?,
                    "http" | "https" => http_connect(&mut s, host, port, user, password).await?,
                    _ => socks5(&mut s, host, port, user, password.unwrap_or("")).await?,
                }
                Ok(s)
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), fut).await.map_err(|_| format!("Tidsgräns vid anslutning till {host}:{port}"))?
}

/// Proxyns lösenord (DPAPI-skyddat i inställningarna).
pub fn proxy_password(p: Option<&ProxySettings>) -> Option<String> {
    p?.protected_password.as_deref().and_then(|pw| remotish_core::secret::unprotect_password(pw).ok())
}

fn io(e: std::io::Error) -> String {
    format!("Proxyn: {e}")
}

/// SOCKS4a (RFC-utkastet "SOCKS 4A"): värdnamn skickas till proxyn när det inte är en IPv4-adress.
pub async fn socks4<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(s: &mut S, host: &str, port: u16, user: &str) -> Result<(), String> {
    let mut req = vec![4u8, 1];
    req.extend_from_slice(&port.to_be_bytes());
    match host.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => {
            req.extend_from_slice(&ip.octets());
            req.extend_from_slice(user.as_bytes());
            req.push(0);
        }
        Err(_) => {
            req.extend_from_slice(&[0, 0, 0, 1]);
            req.extend_from_slice(user.as_bytes());
            req.push(0);
            req.extend_from_slice(host.as_bytes());
            req.push(0);
        }
    }
    s.write_all(&req).await.map_err(io)?;
    let mut reply = [0u8; 8];
    s.read_exact(&mut reply).await.map_err(io)?;
    if reply[1] != 0x5A {
        return Err(format!("SOCKS4-proxyn nekade anslutningen till {host}:{port} (kod {})", reply[1]));
    }
    Ok(())
}

/// SOCKS5 (RFC 1928) med metoderna "ingen autentisering" och användarnamn/lösenord (RFC 1929).
pub async fn socks5<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(s: &mut S, host: &str, port: u16, user: &str, password: &str) -> Result<(), String> {
    let methods: &[u8] = if user.is_empty() { &[0] } else { &[0, 2] };
    let mut hello = vec![5u8, methods.len() as u8];
    hello.extend_from_slice(methods);
    s.write_all(&hello).await.map_err(io)?;
    let mut choice = [0u8; 2];
    s.read_exact(&mut choice).await.map_err(io)?;
    match choice[1] {
        0 => {}
        2 => {
            let mut auth = vec![1u8, user.len() as u8];
            auth.extend_from_slice(user.as_bytes());
            auth.push(password.len() as u8);
            auth.extend_from_slice(password.as_bytes());
            s.write_all(&auth).await.map_err(io)?;
            let mut r = [0u8; 2];
            s.read_exact(&mut r).await.map_err(io)?;
            if r[1] != 0 {
                return Err("SOCKS5-proxyn godtog inte användarnamn och lösenord".into());
            }
        }
        _ => return Err("SOCKS5-proxyn kräver en autentisering som inte stöds".into()),
    }
    let mut req = vec![5u8, 1, 0];
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            req.push(1);
            req.extend_from_slice(&ip.octets());
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            req.push(4);
            req.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            req.push(3);
            req.push(host.len() as u8);
            req.extend_from_slice(host.as_bytes());
        }
    }
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).await.map_err(io)?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await.map_err(io)?;
    if head[1] != 0 {
        return Err(format!("SOCKS5-proxyn nekade anslutningen till {host}:{port} (kod {})", head[1]));
    }
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await.map_err(io)?;
            l[0] as usize
        }
        _ => return Err("SOCKS5-proxyn svarade med okänd adresstyp".into()),
    };
    let mut rest = vec![0u8; skip + 2];
    s.read_exact(&mut rest).await.map_err(io)?;
    Ok(())
}

/// HTTP CONNECT (RFC 9110 9.3.6), med Basic-inloggning när användarnamn anges.
pub async fn http_connect<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(s: &mut S, host: &str, port: u16, user: &str, password: Option<&str>) -> Result<(), String> {
    let authority = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if !user.is_empty() {
        req.push_str(&format!("Proxy-Authorization: Basic {}\r\n", base64(format!("{user}:{}", password.unwrap_or("")).as_bytes())));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.map_err(io)?;
    // Läs svarshuvudet byte för byte så att inget av tunnelns data konsumeras.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut b = [0u8; 1];
        if s.read(&mut b).await.map_err(io)? == 0 {
            return Err("HTTP-proxyn stängde anslutningen".into());
        }
        head.push(b[0]);
        if head.len() > 16 * 1024 {
            return Err("HTTP-proxyns svar är för långt".into());
        }
    }
    let text = String::from_utf8_lossy(&head);
    let status = text.lines().next().unwrap_or_default().to_string();
    if status.split_whitespace().nth(1) != Some("200") {
        return Err(format!("HTTP-proxyn nekade CONNECT till {authority}: {status}"));
    }
    Ok(())
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_auth_encoding() {
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[tokio::test]
    async fn socks4a_request_and_reply() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let t = tokio::spawn(async move { socks4(&mut client, "intern.server", 22, "kalle").await });
        let mut buf = vec![0u8; 8 + 6 + 14];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf[..8], &[4, 1, 0, 22, 0, 0, 0, 1]);
        assert_eq!(&buf[8..], b"kalle\0intern.server\0");
        server.write_all(&[0, 0x5A, 0, 0, 0, 0, 0, 0]).await.unwrap();
        t.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn socks5_with_password() {
        let (mut client, mut server) = tokio::io::duplex(256);
        let t = tokio::spawn(async move { socks5(&mut client, "10.1.2.3", 2222, "u", "p").await });
        let mut hello = [0u8; 4];
        server.read_exact(&mut hello).await.unwrap();
        assert_eq!(hello, [5, 2, 0, 2]);
        server.write_all(&[5, 2]).await.unwrap();
        let mut auth = [0u8; 5];
        server.read_exact(&mut auth).await.unwrap();
        assert_eq!(auth, [1, 1, b'u', 1, b'p']);
        server.write_all(&[1, 0]).await.unwrap();
        let mut req = [0u8; 10];
        server.read_exact(&mut req).await.unwrap();
        assert_eq!(req, [5, 1, 0, 1, 10, 1, 2, 3, 0x08, 0xAE]);
        server.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
        t.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn http_connect_ok_and_refused() {
        let (mut client, mut server) = tokio::io::duplex(1024);
        let t = tokio::spawn(async move { http_connect(&mut client, "srv", 22, "a", Some("b")).await });
        let mut buf = vec![0u8; 1024];
        let n = server.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        assert!(req.starts_with("CONNECT srv:22 HTTP/1.1\r\n") && req.contains("Proxy-Authorization: Basic YTpi"), "{req}");
        server.write_all(b"HTTP/1.1 200 Connection established\r\n\r\nSSH-2.0").await.unwrap();
        t.await.unwrap().unwrap();
        let (mut client, mut server) = tokio::io::duplex(1024);
        let t = tokio::spawn(async move { http_connect(&mut client, "srv", 22, "", None).await });
        let n = server.read(&mut buf).await.unwrap();
        assert!(!String::from_utf8_lossy(&buf[..n]).contains("Authorization"));
        server.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await.unwrap();
        assert!(t.await.unwrap().unwrap_err().contains("403"));
    }
}
