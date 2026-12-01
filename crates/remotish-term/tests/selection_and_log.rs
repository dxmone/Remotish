//! Tester av markering/kopiering och sessionsloggning.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use chrono::{NaiveDate, NaiveDateTime, TimeDelta};
use remotish_term::{LogWriter, Point, Terminal};

fn feed(t: &mut Terminal, s: &str) {
    t.feed(s.as_bytes());
}

// ---------------------------------------------------------------------------
// Markering
// ---------------------------------------------------------------------------

#[test]
fn selection_single_line() {
    let mut t = Terminal::new(20, 3);
    feed(&mut t, "hello world");
    t.set_selection(Point::new(0, 6), Point::new(0, 10));
    assert_eq!(t.selection_text().unwrap(), "world");
    // Omvänd ordning ger samma resultat.
    t.set_selection(Point::new(0, 10), Point::new(0, 6));
    assert_eq!(t.selection_text().unwrap(), "world");
    t.clear_selection();
    assert_eq!(t.selection_text(), None);
}

#[test]
fn selection_multi_line_trims_trailing_spaces() {
    let mut t = Terminal::new(20, 3);
    feed(&mut t, "first\r\nsecond\r\nthird");
    t.set_selection(Point::new(0, 2), Point::new(2, 2));
    assert_eq!(t.selection_text().unwrap(), "rst\nsecond\nthi");
}

#[test]
fn selection_joins_wrapped_lines() {
    let mut t = Terminal::new(10, 4);
    feed(&mut t, "0123456789abcdef\r\nnext");
    assert!(t.screen_row(0).is_wrapped());
    t.set_selection(Point::new(0, 0), Point::new(2, 9));
    assert_eq!(t.selection_text().unwrap(), "0123456789abcdef\nnext");
    // Mjukbrytning med mellanslag i brytpunkten bevaras.
    let mut t = Terminal::new(5, 3);
    feed(&mut t, "abcd efgh");
    t.set_selection(Point::new(0, 0), Point::new(1, 4));
    assert_eq!(t.selection_text().unwrap(), "abcd efgh");
}

#[test]
fn selection_includes_scrollback() {
    let mut t = Terminal::new(10, 2);
    feed(&mut t, "old1\r\nold2\r\nnew1\r\nnew2");
    assert_eq!(t.scrollback_len(), 2);
    t.set_selection(Point::new(0, 0), Point::new(3, 9));
    assert_eq!(t.selection_text().unwrap(), "old1\nold2\nnew1\nnew2");
    assert_eq!(
        t.text_between(Point::new(1, 0), Point::new(2, 2)),
        "old2\nnew"
    );
}

#[test]
fn selection_with_wide_chars() {
    let mut t = Terminal::new(10, 1);
    feed(&mut t, "a漢字b");
    t.set_selection(Point::new(0, 0), Point::new(0, 9));
    assert_eq!(t.selection_text().unwrap(), "a漢字b");
}

#[test]
fn select_word() {
    let mut t = Terminal::new(30, 1);
    feed(&mut t, "ls /usr/local (bin) done");
    t.select_word(Point::new(0, 6));
    assert_eq!(t.selection_text().unwrap(), "/usr/local");
    t.select_word(Point::new(0, 16));
    assert_eq!(t.selection_text().unwrap(), "bin");
}

#[test]
fn selection_follows_scrollback_eviction() {
    let mut t = Terminal::with_scrollback(10, 2, 3);
    feed(&mut t, "a\r\nb\r\nc\r\nd\r\ne");
    // historik: a b c, skärm: d e
    assert_eq!(t.line(1).unwrap().text(), "b");
    t.set_selection(Point::new(1, 0), Point::new(1, 0));
    feed(&mut t, "\r\nf");
    // 'a' kastades; markeringen flyttas med 'b'.
    assert_eq!(t.selection_text().unwrap(), "b");
    feed(&mut t, "\r\ng\r\nh");
    assert_eq!(t.selection(), None, "markeringen försvinner med raden");
}

#[test]
fn selection_contains() {
    let mut t = Terminal::new(10, 3);
    t.set_selection(Point::new(0, 5), Point::new(1, 2));
    let s = t.selection().unwrap();
    assert!(s.contains(0, 5));
    assert!(s.contains(0, 9));
    assert!(s.contains(1, 0));
    assert!(s.contains(1, 2));
    assert!(!s.contains(0, 4));
    assert!(!s.contains(1, 3));
}

// ---------------------------------------------------------------------------
// Loggning
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SharedBuf {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

fn start_time() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2024, 1, 2)
        .unwrap()
        .and_hms_opt(3, 4, 5)
        .unwrap()
}

/// Klocka som går fram en sekund per anrop.
fn ticking_clock() -> impl FnMut() -> NaiveDateTime + Send + 'static {
    let mut now = start_time();
    move || {
        let t = now;
        now += TimeDelta::seconds(1);
        t
    }
}

#[test]
fn logger_writes_plain_text_with_timestamps() {
    let buf = SharedBuf::default();
    let log = LogWriter::new(buf.clone(), true).with_clock(ticking_clock());
    let mut t = Terminal::new(40, 5);
    t.set_logger(Some(log));
    feed(&mut t, "\x1b[01;32muser@host\x1b[0m:~$ ls\r\n");
    feed(&mut t, "\x1b[01;34mbin\x1b[0m  file\r\n\r\n");
    assert_eq!(
        buf.text(),
        "[2024-01-02 03:04:05] user@host:~$ ls\n\
         [2024-01-02 03:04:06] bin  file\n\
         [2024-01-02 03:04:07] \n"
    );
}

#[test]
fn logger_without_timestamps_and_partial_lines() {
    let buf = SharedBuf::default();
    let mut t = Terminal::new(40, 5);
    t.set_logger(Some(LogWriter::new(buf.clone(), false)));
    feed(&mut t, "abc");
    assert_eq!(buf.text(), "abc");
    feed(&mut t, "\x1b[2K\rdef\r\nghi");
    // Loggen innehåller det som skrevs ut, inte skärmens slutliga innehåll.
    assert_eq!(buf.text(), "abcdef\nghi");
}

#[test]
fn logger_does_not_break_soft_wrapped_lines() {
    let buf = SharedBuf::default();
    let mut t = Terminal::new(5, 3);
    t.set_logger(Some(LogWriter::new(buf.clone(), false)));
    feed(&mut t, "0123456789\r\n");
    assert_eq!(buf.text(), "0123456789\n");
}

#[test]
fn logger_timestamp_only_at_line_start() {
    let buf = SharedBuf::default();
    let mut log = LogWriter::new(buf.clone(), true)
        .with_clock(ticking_clock())
        .with_crlf(true);
    log.write_str("one ");
    log.write_str("two\r\nthree\n");
    assert_eq!(
        buf.text(),
        "[2024-01-02 03:04:05] one two\r\n[2024-01-02 03:04:06] three\r\n"
    );
    assert!(log.timestamps());
    log.set_timestamps(false);
    log.write_str("four\n");
    assert!(buf.text().ends_with("three\r\nfour\r\n"));
    assert!(log.take_error().is_none());
}

#[test]
fn logger_to_file() {
    let dir = std::env::temp_dir().join(format!("remotish-term-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.log");
    let _ = std::fs::remove_file(&path);
    {
        let mut t = Terminal::new(20, 3);
        let log = LogWriter::create(&path, true)
            .unwrap()
            .with_clock(ticking_clock());
        t.set_logger(Some(log));
        feed(&mut t, "\x1b[31mhej\x1b[0m\r\n");
        // Loggern töms vid varje feed, så filen kan läsas direkt.
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "[2024-01-02 03:04:05] hej\n");
        let old = t.set_logger(None);
        assert!(old.is_some());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Loggalternativen: skriv över/lägg till, egen text per rad, vid anslutning/frånkoppling
/// och "bara egen text".
#[test]
fn log_options() {
    let dir = std::env::temp_dir().join(format!("remotish-logopt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("a.log");
    std::fs::write(&p, "gammalt\n").unwrap();
    {
        let mut w = remotish_term::LogWriter::open(&p, true, false).unwrap();
        let mut n = 0;
        w.set_line_prefix(Some(Box::new(move || {
            n += 1;
            format!("<{n}> ")
        })));
        w.write_custom("ANSLUTEN\nrad två");
        w.write_str("hej\nvärld\n");
        w.write_custom("FRÅNKOPPLAD");
        w.flush().unwrap();
    }
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "ANSLUTEN\nrad två\n<1> hej\n<2> värld\nFRÅNKOPPLAD\n", "skrivs över, prefix i stället för tidsstämpel");
    {
        let mut w = remotish_term::LogWriter::open(&p, true, true).unwrap();
        w.set_only_custom(true);
        w.write_str("syns inte\n");
        w.write_custom("BARA EGET");
        w.flush().unwrap();
    }
    assert!(std::fs::read_to_string(&p).unwrap().ends_with("FRÅNKOPPLAD\nBARA EGET\n"), "läggs till, bara egen text");
    std::fs::remove_dir_all(dir).unwrap();
}
