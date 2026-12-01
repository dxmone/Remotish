//! Integrationstester mot riktig C-Kermit 10 i "remote mode" i en
//! Docker-container, med `docker exec -i` som transport.
//!
//! C-Kermit kräver en terminal i remote mode (`/dev/tty`), precis som i en
//! SSH-session. `script` ger den en pty; allt annat går via rören.
//!
//! Körs bara om `REMOTISH_TEST_ZMODEM_CONTAINER` är satt till containerns namn.
//! Om variabeln saknas men `REMOTISH_REQUIRE_INTEGRATION` är satt, fallerar testet.

mod support;

use std::time::Duration;

use remotish_transfer::kermit::{
    KermitConfig, KermitReceiver, KermitSender, MemorySink, OutgoingFile, TransferEvent,
};
use support::{
    Remote, container, docker_sh, docker_write, drive, pseudo_random, remote_sha, require_tools,
    sha256_hex, unique_dir,
};

const SILENCE: Duration = Duration::from_secs(5);

/// Kör `kermit <args>` i `dir` med en pty (som i en SSH-session).
fn spawn_kermit(container: &str, dir: &str, args: &str) -> Remote {
    Remote::spawn(
        container,
        &format!("cd {dir} && exec script -qec 'kermit -Y -i {args}' /dev/null"),
    )
}

fn send_to_kermit(config: KermitConfig, tag: &str) {
    let Some(container) = container() else {
        return;
    };
    require_tools(&container, &["kermit", "script"]);
    let dir = unique_dir(tag);
    docker_sh(&container, &format!("mkdir -p {dir}"));
    let a = pseudo_random(160_000, 21);
    let mut b = vec![0u8; 20_000];
    b.extend(pseudo_random(7_777, 22));
    b.extend(std::iter::repeat_n(0xFF, 3_000));

    let mut remote = spawn_kermit(&container, &dir, "-r");
    // Som en användare: vänta tills `kermit -r` skrivit sin uppmaning.
    let banner = remote.wait_for_output(Duration::from_millis(500));
    assert!(
        String::from_utf8_lossy(&banner).contains("SEND"),
        "oväntad banner: {}",
        String::from_utf8_lossy(&banner)
    );
    let mut tx = KermitSender::new(
        vec![
            OutgoingFile::from_bytes("forsta.bin", a.clone()),
            OutgoingFile::from_bytes("andra.bin", b.clone()),
        ],
        config,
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

#[test]
fn kermit_send_to_ckermit() {
    send_to_kermit(KermitConfig::default(), "k-till");
}

#[test]
fn kermit_send_to_ckermit_type1_8bit_prefix() {
    send_to_kermit(
        KermitConfig {
            block_check: 1,
            eight_bit_prefix: true,
            repeat_prefix: false,
            attributes: false,
            ..Default::default()
        },
        "k-till-typ1",
    );
}

fn receive_from_kermit(config: KermitConfig, tag: &str) {
    let Some(container) = container() else {
        return;
    };
    require_tools(&container, &["kermit", "script"]);
    let dir = unique_dir(tag);
    docker_sh(&container, &format!("mkdir -p {dir}"));
    let a = pseudo_random(200_000, 31);
    let mut b = pseudo_random(12_345, 32);
    b.extend(vec![0u8; 5_000]);
    docker_write(&container, &format!("{dir}/ett.bin"), &a);
    docker_write(&container, &format!("{dir}/tva.bin"), &b);

    let mut remote = spawn_kermit(&container, &dir, "-s ett.bin tva.bin");
    let attributes = config.attributes;
    let mut rx = KermitReceiver::new(MemorySink::default(), config);
    rx.start();
    let events = drive(&mut remote, &mut rx, SILENCE);
    assert!(events.contains(&TransferEvent::Finished), "{events:?}");
    if attributes {
        // C-Kermit skickar storleken i A-paketet.
        assert!(events.contains(&TransferEvent::FileStarted {
            name: "ett.bin".into(),
            size: Some(a.len() as u64),
            offset: 0
        }));
    }
    remote.finish();
    let sink = rx.into_sink();
    assert_eq!(sink.files.len(), 2, "{events:?}");
    assert_eq!(sink.files[0].0.name, "ett.bin");
    assert_eq!(sha256_hex(&sink.files[0].1), sha256_hex(&a));
    assert_eq!(sink.files[1].0.name, "tva.bin");
    assert_eq!(sha256_hex(&sink.files[1].1), sha256_hex(&b));
    docker_sh(&container, &format!("rm -rf {dir}"));
}

#[test]
fn kermit_receive_from_ckermit() {
    receive_from_kermit(KermitConfig::default(), "k-fran");
}

#[test]
fn kermit_receive_from_ckermit_type1_no_attributes() {
    receive_from_kermit(
        KermitConfig {
            block_check: 1,
            repeat_prefix: false,
            attributes: false,
            ..Default::default()
        },
        "k-fran-typ1",
    );
}
