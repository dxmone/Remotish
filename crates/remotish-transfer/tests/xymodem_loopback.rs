//! Rena tester: vår XMODEM/YMODEM-sändare mot vår egen mottagare, inklusive
//! störningar på linjen.

use remotish_transfer::xymodem::{
    CAN, DirectorySink, MemorySink, NAK, OutgoingFile, Protocol, ReceiverConfig, SenderConfig,
    TransferEvent, XymodemReceiver, XymodemSender,
};

fn pseudo_random(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    let mut v: Vec<u8> = (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as u8
        })
        .collect();
    // XMODEM tar bort avslutande SUB; se till att datat inte slutar så.
    if let Some(last) = v.last_mut()
        && *last == 0x1A
    {
        *last = 0x1B;
    }
    v
}

struct Outcome<S: remotish_transfer::ReceiveSink> {
    rx: XymodemReceiver<S>,
    tx_events: Vec<TransferEvent>,
    rx_events: Vec<TransferEvent>,
    rx_bytes: Vec<u8>,
}

/// Kör sändare och mottagare mot varandra. `line` får ändra eller tömma
/// sändarens utgående bitar (index, data). Om inget händer anropas
/// mottagarens `on_timeout`, som i appen.
fn run<S: remotish_transfer::ReceiveSink>(
    files: Vec<OutgoingFile>,
    tx_cfg: SenderConfig,
    sink: S,
    rx_cfg: ReceiverConfig,
    mut line: impl FnMut(usize, &mut Vec<u8>),
) -> Outcome<S> {
    let mut tx = XymodemSender::new(files, tx_cfg);
    let mut rx = XymodemReceiver::new(sink, rx_cfg);
    tx.start();
    rx.start();
    let mut tx_events = Vec::new();
    let mut rx_events = Vec::new();
    let mut rx_bytes = Vec::new();
    let mut chunk_no = 0;
    let mut idle = 0;
    for _ in 0..1_000_000 {
        let mut progressed = false;
        if let Some(mut b) = tx.poll_transmit() {
            line(chunk_no, &mut b);
            chunk_no += 1;
            rx.feed(&b);
            progressed = true;
        }
        if let Some(b) = rx.poll_transmit() {
            rx_bytes.extend_from_slice(&b);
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
            idle += 1;
            assert!(idle < 50, "låst: tx={tx_events:?} rx={rx_events:?}");
            rx.on_timeout();
        }
    }
    assert!(tx.is_finished() && rx.is_finished());
    Outcome {
        rx,
        tx_events,
        rx_events,
        rx_bytes,
    }
}

fn xmodem_roundtrip(protocol: Protocol, use_crc: bool, len: usize) {
    let data = pseudo_random(len, 0xC0FFEE + len as u32);
    let o = run(
        vec![OutgoingFile::from_bytes("x.bin", data.clone())],
        SenderConfig::new(protocol),
        MemorySink::default(),
        ReceiverConfig {
            use_crc,
            ..ReceiverConfig::xmodem("mål.bin")
        },
        |_, _| {},
    );
    assert!(
        o.tx_events.contains(&TransferEvent::Finished),
        "{:?}",
        o.tx_events
    );
    assert!(
        o.rx_events.contains(&TransferEvent::Finished),
        "{:?}",
        o.rx_events
    );
    let sink = o.rx.into_sink();
    assert_eq!(sink.files.len(), 1);
    assert_eq!(sink.files[0].0.name, "mål.bin");
    assert_eq!(sink.files[0].1.len(), data.len());
    assert!(sink.files[0].1 == data, "innehållet skiljer sig");
}

#[test]
fn xmodem_crc_odd_size() {
    xmodem_roundtrip(Protocol::Xmodem, true, 10_000 + 77);
}

#[test]
fn xmodem_checksum_odd_size() {
    xmodem_roundtrip(Protocol::Xmodem, false, 4_321);
}

#[test]
fn xmodem_exact_blocks() {
    xmodem_roundtrip(Protocol::Xmodem, true, 128 * 40);
}

#[test]
fn xmodem_1k_sizes() {
    for len in [1, 127, 128, 129, 1024, 1025, 1024 * 9 + 300] {
        xmodem_roundtrip(Protocol::Xmodem1k, true, len);
    }
}

#[test]
fn xmodem_empty_file() {
    let o = run(
        vec![OutgoingFile::from_bytes("tom.bin", Vec::new())],
        SenderConfig::new(Protocol::Xmodem),
        MemorySink::default(),
        ReceiverConfig::xmodem("tom.bin"),
        |_, _| {},
    );
    let sink = o.rx.into_sink();
    assert_eq!(sink.files.len(), 1);
    assert!(sink.files[0].1.is_empty());
}

#[test]
fn xmodem_only_first_file() {
    let o = run(
        vec![
            OutgoingFile::from_bytes("a.bin", vec![1, 2, 3]),
            OutgoingFile::from_bytes("b.bin", vec![4, 5, 6]),
        ],
        SenderConfig::new(Protocol::Xmodem),
        MemorySink::default(),
        ReceiverConfig::xmodem("a.bin"),
        |_, _| {},
    );
    assert!(o.tx_events.contains(&TransferEvent::FileSkipped {
        name: "b.bin".into()
    }));
    assert_eq!(o.rx.into_sink().files[0].1, vec![1, 2, 3]);
}

#[test]
fn crc_falls_back_to_checksum() {
    let mut rx = XymodemReceiver::new(MemorySink::default(), ReceiverConfig::xmodem("f"));
    rx.start();
    for _ in 0..3 {
        rx.on_timeout();
    }
    assert_eq!(rx.poll_transmit().unwrap_or_default(), b"CCC\x15");
    // En sändare som nu svarar i checksummeläge accepteras.
    let mut tx = XymodemSender::new(
        vec![OutgoingFile::from_bytes("f", b"hej".to_vec())],
        SenderConfig::default(),
    );
    tx.feed(&[NAK]);
    for _ in 0..10 {
        if let Some(b) = tx.poll_transmit() {
            rx.feed(&b);
        }
        if let Some(b) = rx.poll_transmit() {
            tx.feed(&b);
        }
    }
    assert!(tx.is_finished() && rx.is_finished());
    assert_eq!(rx.into_sink().files[0].1, b"hej");
}

#[test]
fn ymodem_multiple_files() {
    let mut a = pseudo_random(200_000 + 3, 1);
    // YMODEM använder storleken: avslutande SUB ska bevaras.
    a.extend_from_slice(&[0x1A, 0x1A]);
    let b = pseudo_random(100, 2);
    let files = vec![
        ("a.bin", a.clone()),
        ("tom.bin", Vec::new()),
        ("b.bin", b.clone()),
        ("c.bin", pseudo_random(1024 * 3, 3)),
    ];
    let o = run(
        files
            .iter()
            .map(|(n, d)| OutgoingFile::from_bytes(*n, d.clone()))
            .collect(),
        SenderConfig::new(Protocol::Ymodem),
        MemorySink::default(),
        ReceiverConfig::ymodem(),
        |_, _| {},
    );
    assert!(o.tx_events.contains(&TransferEvent::Finished));
    assert!(o.rx_events.contains(&TransferEvent::Finished));
    let sink = o.rx.into_sink();
    assert_eq!(sink.files.len(), files.len());
    for ((info, got), (name, want)) in sink.files.iter().zip(&files) {
        assert_eq!(info.name, *name);
        assert_eq!(info.size, Some(want.len() as u64));
        assert!(got == want, "{name} skiljer sig");
    }
}

#[test]
fn ymodem_corrupted_block_is_naked_and_resent() {
    let data = pseudo_random(20_000, 9);
    let o = run(
        vec![OutgoingFile::from_bytes("f.bin", data.clone())],
        SenderConfig::new(Protocol::Ymodem),
        MemorySink::default(),
        ReceiverConfig::ymodem(),
        |i, b| {
            if i == 4 || i == 9 {
                b[200] ^= 0x55;
            }
        },
    );
    assert!(o.rx_bytes.contains(&NAK), "inget NAK skickades");
    assert_eq!(o.rx.into_sink().files[0].1, data);
}

/// Tappar sändarens fjärde block och mottagarens åttonde svar (en ACK).
/// Vid tystnad får antingen sändaren eller mottagaren timeout.
fn lossy_xmodem(sender_times_out: bool) {
    let data = pseudo_random(5_000, 11);
    let mut tx = XymodemSender::new(
        vec![OutgoingFile::from_bytes("f.bin", data.clone())],
        SenderConfig::new(Protocol::Xmodem),
    );
    let mut rx = XymodemReceiver::new(MemorySink::default(), ReceiverConfig::xmodem("f.bin"));
    rx.start();
    let (mut n_tx, mut n_rx, mut timeouts) = (0, 0, 0);
    let mut events = Vec::new();
    while !(tx.is_finished() && rx.is_finished()) {
        let mut progressed = false;
        if let Some(b) = tx.poll_transmit() {
            n_tx += 1;
            if n_tx != 4 {
                rx.feed(&b);
            }
            progressed = true;
        }
        if let Some(b) = rx.poll_transmit() {
            n_rx += 1;
            // Svar nr 8 (en ACK) tappas: sändaren skickar om och mottagaren
            // ser en dubblett.
            if n_rx != 8 {
                tx.feed(&b);
            }
            progressed = true;
        }
        events.extend(std::iter::from_fn(|| rx.poll_event()));
        if !progressed {
            timeouts += 1;
            assert!(timeouts < 10, "låst: {events:?}");
            if sender_times_out {
                tx.on_timeout();
            } else {
                rx.on_timeout();
            }
        }
    }
    assert_eq!(timeouts, 2);
    assert!(
        events.iter().all(|e| !matches!(e, TransferEvent::Error(_))),
        "{events:?}"
    );
    assert_eq!(rx.into_sink().files[0].1, data);
}

#[test]
fn xmodem_lost_block_and_ack_receiver_timeout() {
    lossy_xmodem(false);
}

#[test]
fn xmodem_lost_block_and_ack_sender_timeout() {
    lossy_xmodem(true);
}

#[test]
fn receiver_cancels() {
    let mut tx = XymodemSender::new(
        vec![OutgoingFile::from_bytes("f", pseudo_random(10_000, 5))],
        SenderConfig::new(Protocol::Ymodem),
    );
    let mut rx = XymodemReceiver::new(MemorySink::default(), ReceiverConfig::ymodem());
    rx.start();
    for i in 0..20 {
        if i == 5 {
            rx.cancel();
        }
        if let Some(b) = rx.poll_transmit() {
            tx.feed(&b);
        }
        if let Some(b) = tx.poll_transmit() {
            rx.feed(&b);
        }
    }
    let ev: Vec<_> = std::iter::from_fn(|| tx.poll_event()).collect();
    assert!(tx.is_finished());
    assert!(
        ev.contains(&TransferEvent::Cancelled { by_remote: true }),
        "{ev:?}"
    );
    let ev: Vec<_> = std::iter::from_fn(|| rx.poll_event()).collect();
    assert!(ev.contains(&TransferEvent::Cancelled { by_remote: false }));
    assert!(rx.into_sink().files.is_empty());
}

#[test]
fn sender_cancels() {
    let mut tx = XymodemSender::new(
        vec![OutgoingFile::from_bytes("f", pseudo_random(10_000, 5))],
        SenderConfig::new(Protocol::Xmodem),
    );
    let mut rx = XymodemReceiver::new(MemorySink::default(), ReceiverConfig::xmodem("f"));
    rx.start();
    for i in 0..20 {
        if i == 5 {
            tx.cancel();
        }
        if let Some(b) = rx.poll_transmit() {
            tx.feed(&b);
        }
        if let Some(b) = tx.poll_transmit() {
            rx.feed(&b);
        }
    }
    assert!(rx.is_finished());
    let ev: Vec<_> = std::iter::from_fn(|| rx.poll_event()).collect();
    assert!(
        ev.contains(&TransferEvent::Cancelled { by_remote: true }),
        "{ev:?}"
    );
    // En ensam CAN i datat (inne i ett block) får inte avbryta.
    let mut tx = XymodemSender::new(
        vec![OutgoingFile::from_bytes("f", vec![CAN; 300])],
        SenderConfig::new(Protocol::Xmodem),
    );
    let o = {
        let mut rx = XymodemReceiver::new(MemorySink::default(), ReceiverConfig::xmodem("f"));
        rx.start();
        for _ in 0..50 {
            if let Some(b) = rx.poll_transmit() {
                tx.feed(&b);
            }
            if let Some(b) = tx.poll_transmit() {
                rx.feed(&b);
            }
        }
        rx
    };
    assert!(o.is_finished());
    assert_eq!(o.into_sink().files[0].1, vec![CAN; 300]);
}

#[test]
fn ymodem_sanitizes_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    let o = run(
        vec![
            OutgoingFile::from_bytes("../../ond.txt", b"ond".to_vec()),
            OutgoingFile::from_bytes("C:\\Windows\\x.dll", b"x".to_vec()),
        ],
        SenderConfig::new(Protocol::Ymodem),
        DirectorySink::new(dir.path(), false),
        ReceiverConfig::ymodem(),
        |_, _| {},
    );
    let sink = o.rx.into_sink();
    let saved = sink.saved_paths();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0], dir.path().join("ond.txt"));
    assert_eq!(saved[1], dir.path().join("x.dll"));
    assert_eq!(std::fs::read(&saved[0]).expect("läs"), b"ond");
}

#[test]
fn feed_returns_rest_after_session() {
    let mut tx = XymodemSender::new(
        vec![OutgoingFile::from_bytes("f", b"abc".to_vec())],
        SenderConfig::new(Protocol::Xmodem),
    );
    let mut rx = XymodemReceiver::new(MemorySink::default(), ReceiverConfig::xmodem("f"));
    rx.start();
    let mut tail = 0;
    for _ in 0..20 {
        if let Some(b) = rx.poll_transmit() {
            let mut b = b;
            if rx.is_finished() {
                b.extend_from_slice(b"prompt$ ");
            }
            tail = b.len() - tx.feed(&b);
        }
        if let Some(b) = tx.poll_transmit() {
            rx.feed(&b);
        }
    }
    assert!(tx.is_finished());
    assert_eq!(tail, b"prompt$ ".len());
}
