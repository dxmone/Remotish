//! Sessionsloggning av den text som terminalen skriver ut.
//!
//! Loggern kopplas till [`crate::Terminal`] via [`crate::Terminal::set_logger`] och
//! får då bara den utskrivna texten (inga escape-sekvenser), rad för rad.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::Path;

use chrono::NaiveDateTime;

/// Ger texten som skrivs först på varje rad.
pub type LinePrefix = Box<dyn FnMut() -> String + Send>;

/// Klocka som ger aktuell lokal tid; kan bytas ut i tester.
pub type Clock = Box<dyn FnMut() -> NaiveDateTime + Send>;

/// Skriver mottagen text till en fil (eller annan `Write`), valfritt med tidsstämpel per rad.
pub struct LogWriter {
    out: Box<dyn Write + Send>,
    timestamps: bool,
    /// Egen text i början av varje rad (per rad); ersätter tidsstämpeln.
    line_prefix: Option<LinePrefix>,
    /// Logga bara egen text.
    only_custom: bool,
    crlf: bool,
    clock: Clock,
    at_line_start: bool,
    error: Option<io::Error>,
}

impl std::fmt::Debug for LogWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogWriter")
            .field("timestamps", &self.timestamps)
            .field("crlf", &self.crlf)
            .field("at_line_start", &self.at_line_start)
            .finish_non_exhaustive()
    }
}

impl LogWriter {
    /// Öppnar (eller skapar) en loggfil i tilläggsläge.
    pub fn create(path: impl AsRef<Path>, timestamps: bool) -> io::Result<LogWriter> {
        Self::open(path, timestamps, true)
    }

    /// Öppnar loggfilen och lägger till (ppend) eller skriver över.
    pub fn open(path: impl AsRef<Path>, timestamps: bool, append: bool) -> io::Result<LogWriter> {
        let mut o = OpenOptions::new();
        o.create(true);
        if append {
            o.append(true);
        } else {
            o.write(true).truncate(true);
        }
        let file: File = o.open(path)?;
        Ok(LogWriter::new(BufWriter::new(file), timestamps))
    }

    /// Egen text först på varje rad (ersätter tidsstämpeln), eller None.
    pub fn set_line_prefix(&mut self, prefix: Option<LinePrefix>) {
        self.line_prefix = prefix;
    }

    /// Logga bara egen text ([Self::write_custom] och radprefix), inte terminalens utdata.
    pub fn set_only_custom(&mut self, on: bool) {
        self.only_custom = on;
    }

    /// Skriver egen text (vid anslutning/frånkoppling), \n = radslut.
    pub fn write_custom(&mut self, text: &str) {
        if !self.at_line_start {
            self.newline_raw();
        }
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.newline_raw();
            }
            self.write_bytes(line.trim_end_matches('\r').as_bytes());
        }
        self.newline_raw();
    }

    fn newline_raw(&mut self) {
        let nl: &[u8] = if self.crlf { b"\r\n" } else { b"\n" };
        self.write_bytes(nl);
        self.at_line_start = true;
    }

    /// Skapar en logger som skriver till godtycklig `Write`.
    pub fn new<W: Write + Send + 'static>(out: W, timestamps: bool) -> LogWriter {
        LogWriter {
            out: Box::new(out),
            timestamps,
            line_prefix: None,
            only_custom: false,
            crlf: false,
            clock: Box::new(|| chrono::Local::now().naive_local()),
            at_line_start: true,
            error: None,
        }
    }

    /// Byter klocka (för deterministiska tester).
    pub fn with_clock(mut self, clock: impl FnMut() -> NaiveDateTime + Send + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// Använd CRLF i stället för LF som radslut.
    pub fn with_crlf(mut self, crlf: bool) -> Self {
        self.crlf = crlf;
        self
    }

    pub fn set_timestamps(&mut self, on: bool) {
        self.timestamps = on;
    }

    pub fn timestamps(&self) -> bool {
        self.timestamps
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        if self.error.is_some() {
            return;
        }
        if let Err(e) = self.out.write_all(bytes) {
            self.error = Some(e);
        }
    }

    fn line_prefix(&mut self) {
        if self.at_line_start {
            self.at_line_start = false;
            if let Some(p) = self.line_prefix.as_mut() {
                let text = p();
                self.write_bytes(text.as_bytes());
            } else if self.timestamps && !self.only_custom {
                let now = (self.clock)();
                let prefix = format!("[{}] ", now.format("%Y-%m-%d %H:%M:%S"));
                self.write_bytes(prefix.as_bytes());
            }
        }
    }

    /// Loggar ett utskrivet tecken.
    pub fn write_char(&mut self, c: char) {
        if self.only_custom {
            return;
        }
        if c == '\n' {
            self.newline();
            return;
        }
        self.line_prefix();
        let mut buf = [0u8; 4];
        let s = c.encode_utf8(&mut buf);
        self.write_bytes(s.as_bytes());
    }

    /// Loggar en textsträng; `\n` tolkas som radslut, `\r` ignoreras.
    pub fn write_str(&mut self, s: &str) {
        for c in s.chars() {
            if c != '\r' {
                self.write_char(c);
            }
        }
    }

    /// Avslutar aktuell rad.
    pub fn newline(&mut self) {
        if self.only_custom {
            return;
        }
        self.line_prefix();
        let nl: &[u8] = if self.crlf { b"\r\n" } else { b"\n" };
        self.write_bytes(nl);
        self.at_line_start = true;
    }

    /// Tömmer bufferten till filen.
    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    /// Tömmer bufferten och sparar ett eventuellt fel till [`Self::take_error`].
    pub(crate) fn flush_quiet(&mut self) {
        if let Err(e) = self.out.flush()
            && self.error.is_none()
        {
            self.error = Some(e);
        }
    }

    /// Hämtar ett eventuellt skrivfel som uppstått sedan förra anropet.
    pub fn take_error(&mut self) -> Option<io::Error> {
        self.error.take()
    }
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        let _ = self.out.flush();
    }
}
