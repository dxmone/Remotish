//! Rena tester: vår ZMODEM-sändare mot vår egen mottagare, inklusive
//! störningar på linjen.

use remotish_transfer::zmodem::{
    MemorySink, OutgoingFile, ReceiverConfig, SenderConfig, ZmodemEvent, ZmodemReceiver,
    ZmodemSender,
};

fn pseudo_random(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as u8
        })
        .collect()
}

/// Kör sändare och mottagare mot varandra. `corrupt` får ändra sändarens
/// utgående block (index, data).
fn run(
    files: Vec<OutgoingFile>,
    rx_cfg: ReceiverConfig,
    tx_cfg: SenderConfig,
    mut corrupt: impl FnMut(usize, &mut Vec<u8>),
) -> (
    ZmodemReceiver<MemorySink>,
    Vec<ZmodemEvent>,
    Vec<ZmodemEvent>,
) {
    let mut tx = ZmodemSender::new(files, tx_cfg);
    let mut rx = ZmodemReceiver::new(MemorySink::default(), rx_cfg);
    tx.start();
    let mut tx_events = Vec::new();
    let mut rx_events = Vec::new();
    let mut chunk_no = 0;
    for _ in 0..1_000_000 {
        let mut progressed = false;
        if let Some(mut b) = tx.poll_transmit() {
            corrupt(chunk_no, &mut b);
            chunk_no += 1;
            rx.feed(&b);
            progressed = true;
        }
        if let Some(b) = rx.poll_transmit() {
            tx.feed(&b);
            progressed = true;
        }
        while let Some(e) = tx.poll_event() {
            tx_events.push(e);
        }
        while let Some(e) = rx.poll_event() {
            rx_events.push(e);
        }
        if tx.is_finished() && rx.is_finished() {
            break;
        }
        if !progressed {
            // Ingen trafik: simulera timeout.
            tx.on_timeout();
            rx.on_timeout();
        }
    }
    assert!(tx.is_finished(), "sändaren blev inte klar: {tx_events:?}");
    assert!(rx.is_finished(), "mottagaren blev inte klar: {rx_events:?}");
    (rx, tx_events, rx_events)
}

#[test]
fn loopback_multiple_files_crc32_and_crc16() {
    for crc32 in [true, false] {
        let a = pseudo_random(200_000, 1);
        let b = pseudo_random(1, 2);
        let c = Vec::new();
        let files = vec![
            OutgoingFile::from_bytes("a.bin", a.clone()),
            OutgoingFile::from_bytes("b.bin", b.clone()),
            OutgoingFile::from_bytes("tom.bin", c.clone()),
        ];
        let rx_cfg = ReceiverConfig {
            use_crc32: crc32,
            ..Default::default()
        };
        let (rx, tx_ev, rx_ev) = run(files, rx_cfg, SenderConfig::default(), |_, _| {});
        let sink = rx.into_sink();
        assert_eq!(sink.files.len(), 3);
        assert_eq!(sink.files[0].0.name, "a.bin");
        assert_eq!(sink.files[0].1, a);
        assert_eq!(sink.files[1].1, b);
        assert_eq!(sink.files[2].1, c);
        assert!(tx_ev.contains(&ZmodemEvent::Finished));
        assert!(rx_ev.contains(&ZmodemEvent::Finished));
        assert_eq!(
            rx_ev
                .iter()
                .filter(|e| matches!(e, ZmodemEvent::FileCompleted { .. }))
                .count(),
            3
        );
    }
}

#[test]
fn loopback_escape_control_and_big_blocks() {
    let data: Vec<u8> = (0..=255u8).cycle().take(50_000).collect();
    let rx_cfg = ReceiverConfig {
        escape_control: true,
        ..Default::default()
    };
    let tx_cfg = SenderConfig {
        block_size: 8192,
        ..Default::default()
    };
    let (rx, _, _) = run(
        vec![OutgoingFile::from_bytes("ctl.bin", data.clone())],
        rx_cfg,
        tx_cfg,
        |_, _| {},
    );
    assert_eq!(rx.into_sink().files[0].1, data);
}

#[test]
fn loopback_recovers_from_corruption() {
    let data = pseudo_random(100_000, 7);
    let mut corrupted = 0;
    let (rx, _, _) = run(
        vec![OutgoingFile::from_bytes("x.bin", data.clone())],
        ReceiverConfig::default(),
        SenderConfig::default(),
        |i, chunk| {
            // Förstör några datablock mitt i överföringen.
            if (i == 10 || i == 40 || i == 41) && chunk.len() > 100 {
                chunk[50] ^= 0x55;
                corrupted += 1;
            }
        },
    );
    assert!(corrupted >= 2);
    assert_eq!(rx.into_sink().files[0].1, data);
}

#[test]
fn remote_cancel_is_reported() {
    let mut rx = ZmodemReceiver::new(MemorySink::default(), ReceiverConfig::default());
    let used = rx.feed(b"**\x18B00000000000000\r\x8a\x11");
    assert_eq!(used, 21);
    assert!(
        rx.poll_transmit()
            .is_some_and(|b| b.starts_with(b"**\x18B01"))
    );
    rx.feed(&[0x18; 8]);
    assert!(rx.is_finished());
    assert_eq!(
        rx.poll_event(),
        Some(ZmodemEvent::Cancelled { by_remote: true })
    );
}
