//! Integrationstest mot en riktig TFTP-klient: busybox `tftp` i en Docker-container
//! som når värden via `host.docker.internal`.
//!
//! Körs bara om `REMOTISH_TEST_TFTP=1`. Om variabeln saknas men
//! `REMOTISH_REQUIRE_INTEGRATION` är satt, fallerar testet.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::Output;

use remotish_transfer::tftp::{TftpConfig, TftpEvent, TftpServer};
use sha2::{Digest, Sha256};

const IMAGE: &str = "busybox:latest";

fn enabled() -> bool {
    if std::env::var("REMOTISH_TEST_TFTP").is_ok_and(|v| v == "1") {
        return true;
    }
    if std::env::var_os("REMOTISH_REQUIRE_INTEGRATION").is_some() {
        panic!("REMOTISH_TEST_TFTP=1 saknas men REMOTISH_REQUIRE_INTEGRATION är satt");
    }
    eprintln!("hoppar över: REMOTISH_TEST_TFTP är inte satt");
    false
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn busybox(script: String) -> Output {
    tokio::process::Command::new("docker")
        .args(["run", "--rm", IMAGE, "sh", "-c", &script])
        .output()
        .await
        .expect("kunde inte köra docker")
}

fn first_word(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn busybox_tftp_get_put_and_traversal() {
    if !enabled() {
        return;
    }
    let outer = tempfile::tempdir().expect("tempdir");
    let root = outer.path().join("tftproot");
    std::fs::create_dir(&root).expect("skapa rot");
    // En hemlig fil utanför roten som inte får gå att hämta.
    std::fs::write(outer.path().join("hemlig.txt"), b"hemligt").expect("skriv hemlig");

    let mut x: u32 = 0xC0FF_EE11;
    let firmware: Vec<u8> = (0..300_000)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 7) as u8
        })
        .collect();
    std::fs::write(root.join("firmware.bin"), &firmware).expect("skriv firmware");
    let firmware_sha = sha256_hex(&firmware);

    let mut config = TftpConfig::new(&root);
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    // Docker Desktops UDP-proxy för host.docker.internal släpper bara igenom svar
    // från porten klienten skickade till, så RFC-lägets nya TID-port når aldrig
    // klienten. Enportsläget testas därför här; RFC-läget testas i tftp_local.rs.
    config.single_port = true;
    let mut server = TftpServer::start(config).await.expect("starta server");
    let port = server.local_addr().port();
    let mut events = server.take_events().expect("händelser");

    // 1. GET med standardblockstorlek (512).
    let out = busybox(format!(
        "tftp -g -r firmware.bin -l /tmp/f host.docker.internal {port} && sha256sum /tmp/f"
    ))
    .await;
    assert!(
        out.status.success(),
        "get: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(first_word(&out), firmware_sha);

    // 2. GET med blksize-option (RFC 2348) och inledande snedstreck.
    let out = busybox(format!(
        "tftp -b 1428 -g -r /firmware.bin -l /tmp/f host.docker.internal {port} && sha256sum /tmp/f"
    ))
    .await;
    assert!(
        out.status.success(),
        "get -b: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(first_word(&out), firmware_sha);

    // 3. PUT: klienten skapar slumpdata, laddar upp och skriver ut sin checksumma.
    let out = busybox(format!(
        "head -c 123457 /dev/urandom > /tmp/u && tftp -p -l /tmp/u -r upp.bin host.docker.internal {port} && sha256sum /tmp/u"
    ))
    .await;
    assert!(
        out.status.success(),
        "put: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let uploaded = std::fs::read(root.join("upp.bin")).expect("uppladdad fil saknas");
    assert_eq!(uploaded.len(), 123_457);
    assert_eq!(sha256_hex(&uploaded), first_word(&out));

    // 4. PUT med blksize.
    let out = busybox(format!(
        "head -c 70000 /dev/urandom > /tmp/u && tftp -b 8192 -p -l /tmp/u -r upp2.bin host.docker.internal {port} && sha256sum /tmp/u"
    ))
    .await;
    assert!(
        out.status.success(),
        "put -b: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let uploaded = std::fs::read(root.join("upp2.bin")).expect("uppladdad fil saknas");
    assert_eq!(sha256_hex(&uploaded), first_word(&out));

    // 5. Traversalförsök ska avvisas med TFTP-fel.
    for bad in ["../hemlig.txt", "sub/../../hemlig.txt", "..\\hemlig.txt"] {
        let out = busybox(format!(
            "tftp -g -r '{bad}' -l /tmp/x host.docker.internal {port}"
        ))
        .await;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "traversal {bad} lyckades!");
        assert!(
            stderr.contains("server error") && stderr.contains("(2)"),
            "förväntade TFTP-fel 2 (access violation) för {bad}, fick: {stderr}"
        );
    }
    // Uppladdning med traversal ska också nekas och inte skapa filen.
    let out = busybox(format!(
        "echo x > /tmp/u && tftp -p -l /tmp/u -r ../utanfor.txt host.docker.internal {port}"
    ))
    .await;
    assert!(!out.status.success(), "traversal-put lyckades!");
    assert!(String::from_utf8_lossy(&out.stderr).contains("server error"));
    assert!(!outer.path().join("utanfor.txt").exists());

    // 6. Fil som saknas ger fel 1.
    let out = busybox(format!(
        "tftp -g -r finns-inte.bin -l /tmp/x host.docker.internal {port}"
    ))
    .await;
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("(1)"));

    server.stop().await;

    let mut completed = 0;
    let mut rejected = 0;
    while let Ok(ev) = events.try_recv() {
        match ev {
            TftpEvent::TransferCompleted { .. } => completed += 1,
            TftpEvent::RequestRejected { .. } => rejected += 1,
            _ => {}
        }
    }
    assert_eq!(completed, 4);
    assert!(rejected >= 4);
}
