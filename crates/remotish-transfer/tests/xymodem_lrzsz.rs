//! Integrationstester mot riktiga lrzsz-binärer (`sx`/`rx`/`sb`/`rb`) i en
//! Docker-container, med `docker exec -i` som transport.
//!
//! Körs bara om `REMOTISH_TEST_ZMODEM_CONTAINER` är satt till containerns namn.
//! Om variabeln saknas men `REMOTISH_REQUIRE_INTEGRATION` är satt, fallerar testet.

mod support;

use std::time::Duration;

use remotish_transfer::xymodem::{
    MemorySink, OutgoingFile, Protocol, ReceiverConfig, SUB, SenderConfig, TransferEvent,
    XymodemReceiver, XymodemSender,
};
use support::{
    Remote, container, docker_sh, docker_write, drive, pseudo_random, remote_sha, require_tools,
    sha256_hex, unique_dir,
};

const SILENCE: Duration = Duration::from_secs(4);

/// Hur sändaren fyller ut sista blocket (`rx` sparar utfyllnaden).
fn padded(data: &[u8], protocol: Protocol) -> Vec<u8> {
    let mut pos = 0;
    while pos < data.len() {
        let rem = data.len() - pos;
        pos += if protocol.block_size() == 1024 && rem > 128 {
            1024
        } else {
            128
        };
    }
    let mut v = data.to_vec();
    v.resize(pos, SUB);
    v
}

fn send_to_rx(protocol: Protocol, cmd: &str, len: usize, tag: &str) {
    let Some(container) = container() else {
        return;
    };
    require_tools(&container, &["rx"]);
    let dir = unique_dir(tag);
    docker_sh(&container, &format!("mkdir -p {dir}"));
    let data = pseudo_random(len, len as u32);
    let mut remote = Remote::spawn(&container, &format!("cd {dir} && exec {cmd} ut.bin"));
    let mut tx = XymodemSender::new(
        vec![OutgoingFile::from_bytes("ut.bin", data.clone())],
        SenderConfig::new(protocol),
    );
    tx.start();
    let events = drive(&mut remote, &mut tx, SILENCE);
    assert!(events.contains(&TransferEvent::Finished), "{events:?}");
    remote.finish();
    let expected = padded(&data, protocol);
    assert_eq!(
        remote_sha(&container, &format!("{dir}/ut.bin")),
        sha256_hex(&expected),
        "sha256 skiljer sig"
    );
    docker_sh(&container, &format!("rm -rf {dir}"));
}

#[test]
fn xmodem_crc_send_to_rx() {
    send_to_rx(Protocol::Xmodem, "rx -c -b", 128 * 800, "x-crc");
}

#[test]
fn xmodem_crc_send_to_rx_odd_size() {
    send_to_rx(Protocol::Xmodem, "rx -c -b", 77_777, "x-crc-udda");
}

#[test]
fn xmodem_checksum_send_to_rx() {
    send_to_rx(Protocol::Xmodem, "rx -b", 60_001, "x-sum");
}

#[test]
fn xmodem_1k_send_to_rx() {
    send_to_rx(Protocol::Xmodem1k, "rx -c -b", 150_000 + 5, "x-1k");
}

fn receive_from_sx(cmd: &str, use_crc: bool, len: usize, tag: &str) {
    let Some(container) = container() else {
        return;
    };
    require_tools(&container, &["sx"]);
    let dir = unique_dir(tag);
    docker_sh(&container, &format!("mkdir -p {dir}"));
    let data = pseudo_random(len, 0xABC + len as u32);
    docker_write(&container, &format!("{dir}/in.bin"), &data);
    let mut remote = Remote::spawn(&container, &format!("cd {dir} && exec {cmd} in.bin"));
    let mut rx = XymodemReceiver::new(
        MemorySink::default(),
        ReceiverConfig {
            use_crc,
            ..ReceiverConfig::xmodem("in.bin")
        },
    );
    rx.start();
    let events = drive(&mut remote, &mut rx, SILENCE);
    assert!(events.contains(&TransferEvent::Finished), "{events:?}");
    remote.finish();
    let sink = rx.into_sink();
    assert_eq!(sink.files.len(), 1);
    // Okänd storlek: avslutande SUB tas bort, så längden blir exakt.
    assert_eq!(sink.files[0].1.len(), data.len());
    assert_eq!(sha256_hex(&sink.files[0].1), sha256_hex(&data));
    docker_sh(&container, &format!("rm -rf {dir}"));
}

#[test]
fn xmodem_crc_receive_from_sx() {
    receive_from_sx("sx -b", true, 100_000 + 3, "sx-crc");
}

#[test]
fn xmodem_checksum_receive_from_sx() {
    receive_from_sx("sx -b", false, 128 * 400, "sx-sum");
}

#[test]
fn xmodem_1k_receive_from_sx() {
    receive_from_sx("sx -k -b", true, 200_000 + 11, "sx-1k");
}

#[test]
fn ymodem_send_two_files_to_rb() {
    let Some(container) = container() else {
        return;
    };
    require_tools(&container, &["rb"]);
    let dir = unique_dir("rb");
    docker_sh(&container, &format!("mkdir -p {dir}"));
    let a = pseudo_random(180_000, 1);
    let b = pseudo_random(54_321, 2);
    let mut remote = Remote::spawn(&container, &format!("cd {dir} && exec rb -b"));
    let mut tx = XymodemSender::new(
        vec![
            OutgoingFile::from_bytes("forsta.bin", a.clone()),
            OutgoingFile::from_bytes("andra.bin", b.clone()),
        ],
        SenderConfig::new(Protocol::Ymodem),
    );
    tx.start();
    let events = drive(&mut remote, &mut tx, SILENCE);
    assert!(events.contains(&TransferEvent::Finished), "{events:?}");
    remote.finish();
    assert_eq!(
        remote_sha(&container, &format!("{dir}/forsta.bin")),
        sha256_hex(&a)
    );
    assert_eq!(
        remote_sha(&container, &format!("{dir}/andra.bin")),
        sha256_hex(&b)
    );
    docker_sh(&container, &format!("rm -rf {dir}"));
}

fn receive_from_sb(cmd: &str, tag: &str) {
    let Some(container) = container() else {
        return;
    };
    require_tools(&container, &["sb"]);
    let dir = unique_dir(tag);
    docker_sh(&container, &format!("mkdir -p {dir}"));
    let mut a = pseudo_random(150_000, 3);
    // YMODEM har storleken: avslutande SUB ska bevaras.
    a.extend_from_slice(&[SUB, SUB, SUB]);
    let b = pseudo_random(99_999, 4);
    docker_write(&container, &format!("{dir}/ett.bin"), &a);
    docker_write(&container, &format!("{dir}/tva.bin"), &b);
    let mut remote = Remote::spawn(
        &container,
        &format!("cd {dir} && exec {cmd} ett.bin tva.bin"),
    );
    let mut rx = XymodemReceiver::new(MemorySink::default(), ReceiverConfig::ymodem());
    rx.start();
    let events = drive(&mut remote, &mut rx, SILENCE);
    assert!(events.contains(&TransferEvent::Finished), "{events:?}");
    remote.finish();
    let sink = rx.into_sink();
    assert_eq!(sink.files.len(), 2);
    assert_eq!(sink.files[0].0.name, "ett.bin");
    assert_eq!(sink.files[0].0.size, Some(a.len() as u64));
    assert!(sink.files[0].0.mtime.is_some());
    assert_eq!(sha256_hex(&sink.files[0].1), sha256_hex(&a));
    assert_eq!(sink.files[1].0.name, "tva.bin");
    assert_eq!(sha256_hex(&sink.files[1].1), sha256_hex(&b));
    docker_sh(&container, &format!("rm -rf {dir}"));
}

#[test]
fn ymodem_receive_two_files_from_sb() {
    receive_from_sb("sb -b", "sb");
}

#[test]
fn ymodem_receive_two_files_from_sb_1k() {
    receive_from_sb("sb -k -b", "sb-1k");
}
