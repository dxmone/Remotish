//! TFTP-servern mot en minimal klient i testet (ingen Docker krävs).
//! Testar både RFC 1350-läget (ny port per överföring) och enportsläget.

use std::net::SocketAddr;
use std::time::Duration;

use remotish_transfer::tftp::{Mode, Packet, TftpConfig, TftpServer, TftpServerHandle};
use tokio::net::UdpSocket;
use tokio::time::timeout;

async fn start(root: &std::path::Path, single_port: bool) -> TftpServerHandle {
    let mut cfg = TftpConfig::new(root);
    cfg.bind = "127.0.0.1:0".parse().expect("adress");
    cfg.single_port = single_port;
    cfg.timeout = Duration::from_secs(1);
    TftpServer::start(cfg).await.expect("starta server")
}

async fn recv(sock: &UdpSocket) -> (Packet, SocketAddr) {
    let mut buf = vec![0u8; 70000];
    let (n, from) = timeout(Duration::from_secs(5), sock.recv_from(&mut buf))
        .await
        .expect("timeout i klienten")
        .expect("recv");
    (Packet::parse(&buf[..n]).expect("giltigt paket"), from)
}

async fn get(
    server: SocketAddr,
    name: &str,
    options: Vec<(String, String)>,
) -> Result<(Vec<u8>, Vec<(String, String)>), (u16, String)> {
    let sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let blksize = options
        .iter()
        .find(|(k, _)| k == "blksize")
        .map(|(_, v)| v.parse::<usize>().expect("tal"))
        .unwrap_or(512);
    let req = Packet::Rrq {
        filename: name.into(),
        mode: Mode::Octet,
        options,
    };
    sock.send_to(&req.encode(), server).await.expect("send");
    let mut data = Vec::new();
    let mut oack = Vec::new();
    let mut expected: u16 = 1;
    loop {
        let (pkt, from) = recv(&sock).await;
        match pkt {
            Packet::Oack { options } => {
                oack = options;
                sock.send_to(&Packet::Ack { block: 0 }.encode(), from)
                    .await
                    .expect("send");
            }
            Packet::Data { block, data: d } => {
                assert_eq!(block, expected);
                data.extend_from_slice(&d);
                sock.send_to(&Packet::Ack { block }.encode(), from)
                    .await
                    .expect("send");
                if d.len() < blksize {
                    return Ok((data, oack));
                }
                expected = expected.wrapping_add(1);
            }
            Packet::Error { code, message } => return Err((code, message)),
            other => panic!("oväntat paket {other:?}"),
        }
    }
}

async fn put(server: SocketAddr, name: &str, content: &[u8]) -> Result<(), (u16, String)> {
    let sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let req = Packet::Wrq {
        filename: name.into(),
        mode: Mode::Octet,
        options: vec![],
    };
    sock.send_to(&req.encode(), server).await.expect("send");
    let mut block: u16 = 0;
    let mut chunks = content.chunks(512).collect::<Vec<_>>();
    if content.len().is_multiple_of(512) {
        chunks.push(&[]);
    }
    let mut it = chunks.into_iter();
    loop {
        let (pkt, from) = recv(&sock).await;
        match pkt {
            Packet::Ack { block: b } if b == block => {
                let Some(chunk) = it.next() else {
                    return Ok(());
                };
                block = block.wrapping_add(1);
                let data = Packet::Data {
                    block,
                    data: chunk.to_vec(),
                };
                sock.send_to(&data.encode(), from).await.expect("send");
            }
            Packet::Error { code, message } => return Err((code, message)),
            other => panic!("oväntat paket {other:?}"),
        }
    }
}

async fn exercise(single_port: bool) {
    let outer = tempfile::tempdir().expect("tempdir");
    let root = outer.path().join("rot");
    std::fs::create_dir(&root).expect("mkdir");
    std::fs::write(outer.path().join("hemlig.txt"), b"x").expect("write");
    let content: Vec<u8> = (0..100_000u32).map(|i| (i * 13 % 251) as u8).collect();
    std::fs::write(root.join("a.bin"), &content).expect("write");
    // Exakt multipel av blockstorleken: kräver ett avslutande tomt block.
    std::fs::write(root.join("jamn.bin"), vec![7u8; 1024]).expect("write");

    let server = start(&root, single_port).await;
    let addr = server.local_addr();

    let (data, oack) = get(addr, "a.bin", vec![]).await.expect("get");
    assert_eq!(data, content);
    assert!(oack.is_empty());

    let (data, oack) = get(
        addr,
        "a.bin",
        vec![
            ("blksize".into(), "1400".into()),
            ("tsize".into(), "0".into()),
        ],
    )
    .await
    .expect("get blksize");
    assert_eq!(data, content);
    assert!(oack.contains(&("blksize".into(), "1400".into())));
    assert!(oack.contains(&("tsize".into(), content.len().to_string())));

    let (data, _) = get(addr, "jamn.bin", vec![]).await.expect("get jämn");
    assert_eq!(data.len(), 1024);

    put(addr, "ny.bin", &content).await.expect("put");
    assert_eq!(std::fs::read(root.join("ny.bin")).expect("läs"), content);
    put(addr, "jamn-upp.bin", &[1u8; 512])
        .await
        .expect("put jämn");
    assert_eq!(
        std::fs::read(root.join("jamn-upp.bin")).expect("läs").len(),
        512
    );

    for bad in ["../hemlig.txt", "..\\hemlig.txt", "x/../../hemlig.txt"] {
        let err = get(addr, bad, vec![])
            .await
            .expect_err("traversal ska nekas");
        assert_eq!(err.0, 2, "{bad}: {err:?}");
    }
    let err = put(addr, "../ut.txt", b"x")
        .await
        .expect_err("traversal-put");
    assert_eq!(err.0, 2);
    assert!(!outer.path().join("ut.txt").exists());

    let err = get(addr, "saknas.bin", vec![]).await.expect_err("saknas");
    assert_eq!(err.0, 1);

    server.stop().await;
}

#[tokio::test]
async fn local_client_rfc_mode() {
    exercise(false).await;
}

#[tokio::test]
async fn local_client_single_port_mode() {
    exercise(true).await;
}

#[tokio::test]
async fn stopped_server_does_not_answer() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a"), b"hej").expect("write");
    let server = start(dir.path(), false).await;
    let addr = server.local_addr();
    server.stop().await;
    let sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let req = Packet::Rrq {
        filename: "a".into(),
        mode: Mode::Octet,
        options: vec![],
    };
    let _ = sock.send_to(&req.encode(), addr).await;
    let mut buf = [0u8; 600];
    let res = timeout(Duration::from_millis(500), sock.recv_from(&mut buf)).await;
    assert!(!matches!(res, Ok(Ok(_))), "servern svarade efter stop");
}
