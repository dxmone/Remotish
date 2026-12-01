//! Rena tester: vår Kermit-sändare mot vår egen mottagare, inklusive
//! störningar på linjen.

use std::io;

use remotish_transfer::kermit::{
    DirectorySink, FileInfo, KermitConfig, KermitReceiver, KermitSender, MemorySink, OutgoingFile,
    ReceiveSink, TransferEvent,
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

struct Outcome<S: ReceiveSink> {
    rx: KermitReceiver<S>,
    tx_events: Vec<TransferEvent>,
    rx_events: Vec<TransferEvent>,
}

/// Kör sändare och mottagare mot varandra. `line` får ändra sändarens
/// utgående bitar. Om inget händer anropas båda sidornas `on_timeout`.
fn run<S: ReceiveSink>(
    files: Vec<OutgoingFile>,
    tx_cfg: KermitConfig,
    sink: S,
    rx_cfg: KermitConfig,
    mut line: impl FnMut(usize, &mut Vec<u8>),
) -> Outcome<S> {
    let mut tx = KermitSender::new(files, tx_cfg);
    let mut rx = KermitReceiver::new(sink, rx_cfg);
    rx.start();
    tx.start();
    let mut tx_events = Vec::new();
    let mut rx_events = Vec::new();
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
            if idle % 2 == 0 {
                tx.on_timeout();
            } else {
                rx.on_timeout();
            }
        }
    }
    assert!(tx.is_finished() && rx.is_finished());
    Outcome {
        rx,
        tx_events,
        rx_events,
    }
}

fn roundtrip(cfg: KermitConfig, files: &[(&str, Vec<u8>)]) {
    let o = run(
        files
            .iter()
            .map(|(n, d)| OutgoingFile::from_bytes(*n, d.clone()))
            .collect(),
        cfg.clone(),
        MemorySink::default(),
        cfg,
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
    assert_eq!(sink.files.len(), files.len());
    for ((info, got), (name, want)) in sink.files.iter().zip(files) {
        assert_eq!(info.name, *name);
        assert!(
            got == want,
            "{name} skiljer sig ({} mot {})",
            got.len(),
            want.len()
        );
    }
}

fn mixed_files() -> Vec<(&'static str, Vec<u8>)> {
    let mut runs = vec![0u8; 3000];
    runs.extend(std::iter::repeat_n(b'~', 500));
    runs.extend(std::iter::repeat_n(0xFF, 500));
    vec![
        ("slump.bin", pseudo_random(50_000 + 13, 7)),
        ("tom.bin", Vec::new()),
        ("alla.bin", (0..=255u8).cycle().take(5_000).collect()),
        ("upprepning.bin", runs),
    ]
}

#[test]
fn kermit_default_crc() {
    roundtrip(KermitConfig::default(), &mixed_files());
}

#[test]
fn kermit_all_check_types() {
    for chk in 1..=3 {
        roundtrip(
            KermitConfig {
                block_check: chk,
                ..Default::default()
            },
            &mixed_files()[1..],
        );
    }
}

#[test]
fn kermit_eight_bit_prefix_no_repeat() {
    roundtrip(
        KermitConfig {
            eight_bit_prefix: true,
            repeat_prefix: false,
            attributes: false,
            ..Default::default()
        },
        &mixed_files(),
    );
}

#[test]
fn kermit_small_packets() {
    roundtrip(
        KermitConfig {
            max_packet_len: 30,
            ..Default::default()
        },
        &mixed_files()[2..],
    );
}

#[test]
fn kermit_corrupted_and_lost_packets() {
    let data = pseudo_random(20_000, 3);
    let o = run(
        vec![OutgoingFile::from_bytes("f.bin", data.clone())],
        KermitConfig::default(),
        MemorySink::default(),
        KermitConfig::default(),
        |i, b| match i {
            // Send-Init förstörd, ett F-/datapaket tappat, några datapaket förstörda.
            0 => b[5] ^= 1,
            2 => b.clear(),
            10 | 11 | 40 => {
                let n = b.len() / 2;
                b[n] = b[n].wrapping_add(1);
            }
            _ => {}
        },
    );
    assert!(
        o.rx_events
            .iter()
            .all(|e| !matches!(e, TransferEvent::Error(_)))
    );
    assert_eq!(o.rx.into_sink().files[0].1, data);
}

#[test]
fn kermit_cancel_both_ways() {
    for receiver_cancels in [false, true] {
        let mut tx = KermitSender::new(
            vec![OutgoingFile::from_bytes("f", pseudo_random(10_000, 5))],
            KermitConfig::default(),
        );
        let mut rx = KermitReceiver::new(MemorySink::default(), KermitConfig::default());
        tx.start();
        for i in 0..30 {
            if i == 10 {
                if receiver_cancels {
                    rx.cancel();
                } else {
                    tx.cancel();
                }
            }
            if let Some(b) = tx.poll_transmit() {
                rx.feed(&b);
            }
            if let Some(b) = rx.poll_transmit() {
                tx.feed(&b);
            }
        }
        assert!(tx.is_finished() && rx.is_finished());
        let (canceller, other): (Vec<_>, Vec<_>) = if receiver_cancels {
            (
                std::iter::from_fn(|| rx.poll_event()).collect(),
                std::iter::from_fn(|| tx.poll_event()).collect(),
            )
        } else {
            (
                std::iter::from_fn(|| tx.poll_event()).collect(),
                std::iter::from_fn(|| rx.poll_event()).collect(),
            )
        };
        assert!(canceller.contains(&TransferEvent::Cancelled { by_remote: false }));
        assert!(
            other
                .iter()
                .any(|e| matches!(e, TransferEvent::Error(m) if m.contains("avbröt"))),
            "{other:?}"
        );
        assert!(rx.into_sink().files.is_empty());
    }
}

#[test]
fn kermit_sanitizes_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    let o = run(
        vec![
            OutgoingFile::from_bytes("../../ond.txt", b"ond".to_vec()),
            OutgoingFile::from_bytes("..", b"x".to_vec()),
        ],
        KermitConfig::default(),
        DirectorySink::new(dir.path(), false),
        KermitConfig::default(),
        |_, _| {},
    );
    assert!(
        o.tx_events
            .contains(&TransferEvent::FileSkipped { name: "..".into() })
    );
    let saved = o.rx.into_sink().saved_paths().to_vec();
    assert_eq!(saved, vec![dir.path().join("ond.txt")]);
    assert_eq!(std::fs::read(&saved[0]).expect("läs"), b"ond");
}

/// Hoppar över filer vars namn börjar på "hoppa".
#[derive(Default)]
struct SkipSink(MemorySink);

impl ReceiveSink for SkipSink {
    type Writer = Vec<u8>;
    fn open(&mut self, info: &FileInfo) -> io::Result<Option<Vec<u8>>> {
        if info.name.starts_with("hoppa") {
            Ok(None)
        } else {
            self.0.open(info)
        }
    }
    fn finish(&mut self, info: &FileInfo, w: Vec<u8>) -> io::Result<()> {
        self.0.finish(info, w)
    }
}

#[test]
fn kermit_receiver_skips_file_and_gets_size() {
    let o = run(
        vec![
            OutgoingFile::from_bytes("hoppa.bin", pseudo_random(5_000, 1)),
            OutgoingFile::from_bytes("ta.bin", pseudo_random(5_000, 2)),
        ],
        KermitConfig::default(),
        SkipSink::default(),
        KermitConfig::default(),
        |_, _| {},
    );
    assert!(o.tx_events.contains(&TransferEvent::FileSkipped {
        name: "hoppa.bin".into()
    }));
    assert!(o.rx_events.contains(&TransferEvent::FileStarted {
        name: "ta.bin".into(),
        size: Some(5_000),
        offset: 0
    }));
    let files = o.rx.into_sink().0.files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].1, pseudo_random(5_000, 2));
}
