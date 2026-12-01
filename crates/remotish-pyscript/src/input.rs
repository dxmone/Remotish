//! Inkommande sessionsdata per flik och crt-skript-API:ts väntesemantik
//! (`WaitForString(s)`, `ReadString`).

use std::collections::HashMap;

/// Max antal byte som buffras per flik innan äldsta datat kastas.
pub(crate) const MAX_BUFFER: usize = 4 * 1024 * 1024;

/// Buffertillstånd för en flik.
#[derive(Debug, Default)]
pub(crate) struct TabInput {
    pub buf: String,
    pub synchronous: bool,
    pub ignore_case: bool,
    pub ignore_escape: bool,
    /// Antal väntande anrop just nu (data buffras då även om
    /// `Synchronous` är falskt).
    pub waiters: usize,
    /// 1-baserat index för senaste träff (`Screen.MatchIndex`), 0 = timeout.
    pub match_index: usize,
    pub esc: EscFilter,
}

impl TabInput {
    /// Tar emot data från värden.
    pub fn feed(&mut self, data: &str) {
        let filtered;
        let data = if self.ignore_escape {
            filtered = self.esc.filter(data);
            filtered.as_str()
        } else {
            data
        };
        if !(self.synchronous || self.waiters > 0) {
            return;
        }
        self.buf.push_str(data);
        if self.buf.len() > MAX_BUFFER {
            let mut cut = self.buf.len() - MAX_BUFFER;
            while !self.buf.is_char_boundary(cut) {
                cut += 1;
            }
            self.buf.drain(..cut);
        }
    }

    /// Försöker matcha och konsumera bufferten. Returnerar
    /// `(1-baserat index, text före träffen)`.
    pub fn try_take(&mut self, patterns: &[String], ignore_case: bool) -> Option<(usize, String)> {
        if patterns.is_empty() {
            if self.buf.is_empty() {
                return None;
            }
            self.match_index = 0;
            return Some((0, std::mem::take(&mut self.buf)));
        }
        let (idx, start, end) = find_earliest(&self.buf, patterns, ignore_case)?;
        let captured = self.buf[..start].to_owned();
        self.buf.drain(..end);
        self.match_index = idx + 1;
        Some((idx + 1, captured))
    }
}

/// Alla flikars buffertar.
#[derive(Debug, Default)]
pub(crate) struct InputState {
    pub tabs: HashMap<usize, TabInput>,
}

impl InputState {
    pub fn tab(&mut self, tab: usize) -> &mut TabInput {
        self.tabs.entry(tab).or_default()
    }
}

/// Hittar den sträng vars första förekomst *avslutas* tidigast i bufferten
/// (jämförelse tecken för tecken). Vid lika slut vinner lägst
/// index. Returnerar `(index, start, slut)` i byte.
pub(crate) fn find_earliest(
    buf: &str,
    patterns: &[String],
    ignore_case: bool,
) -> Option<(usize, usize, usize)> {
    let hay_lower;
    let hay = if ignore_case {
        // ASCII-gemener bevarar byte-positionerna.
        hay_lower = buf.to_ascii_lowercase();
        hay_lower.as_str()
    } else {
        buf
    };
    let mut best: Option<(usize, usize, usize)> = None;
    for (i, pat) in patterns.iter().enumerate() {
        let found = if ignore_case {
            hay.find(pat.to_ascii_lowercase().as_str())
        } else {
            hay.find(pat.as_str())
        };
        if let Some(start) = found {
            let end = start + pat.len();
            if best.is_none_or(|(_, _, e)| end < e) {
                best = Some((i, start, end));
            }
        }
    }
    best
}

/// Tar bort escapesekvenser och osynliga styrtecken (utom `\r`, `\n`,
/// `\t`) ur en dataström – `Screen.IgnoreEscape`. Tillståndet bevaras
/// mellan anrop så att sekvenser kan delas mellan paket.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EscFilter {
    #[default]
    Normal,
    Esc,
    Esc2,
    Csi,
    Osc,
    OscEsc,
}

impl EscFilter {
    pub fn filter(&mut self, data: &str) -> String {
        let mut out = String::with_capacity(data.len());
        for c in data.chars() {
            *self = match *self {
                Self::Normal => match c {
                    '\x1b' => Self::Esc,
                    '\u{9b}' => Self::Csi,
                    '\r' | '\n' | '\t' => {
                        out.push(c);
                        Self::Normal
                    }
                    c if c.is_control() => Self::Normal,
                    c => {
                        out.push(c);
                        Self::Normal
                    }
                },
                Self::Esc => match c {
                    '[' => Self::Csi,
                    ']' | 'P' | '_' | '^' | 'X' => Self::Osc,
                    // Teckenuppsättningsval o.d. har ett extra tecken.
                    '(' | ')' | '*' | '+' | '#' | '%' => Self::Esc2,
                    _ => Self::Normal,
                },
                Self::Esc2 => Self::Normal,
                Self::Csi => {
                    if ('\x40'..='\x7e').contains(&c) {
                        Self::Normal
                    } else {
                        Self::Csi
                    }
                }
                Self::Osc => match c {
                    '\x07' => Self::Normal,
                    '\x1b' => Self::OscEsc,
                    _ => Self::Osc,
                },
                Self::OscEsc => match c {
                    '\\' => Self::Normal,
                    _ => Self::Osc,
                },
            };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pats(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn earliest_end_wins() {
        // "Waiting for 1" avslutas före "Waiting for 10".
        let p = pats(&["Waiting for 10", "Waiting for 1"]);
        assert_eq!(find_earliest("xx Waiting for 10", &p, false), Some((1, 3, 16)));
        let p = pats(&["bc", "abcd"]);
        assert_eq!(find_earliest("abcd", &p, false), Some((0, 1, 3)));
    }

    #[test]
    fn ignore_case_matching() {
        let p = pats(&["PASSWORD:"]);
        assert_eq!(find_earliest("Password: ", &p, false), None);
        assert_eq!(find_earliest("Password: ", &p, true), Some((0, 0, 9)));
    }

    #[test]
    fn take_consumes_through_match() {
        let mut t = TabInput { synchronous: true, ..Default::default() };
        t.feed("output line\r\nprompt$ rest");
        let r = t.try_take(&pats(&["$ "]), false);
        assert_eq!(r, Some((1, "output line\r\nprompt".to_string())));
        assert_eq!(t.buf, "rest");
        assert_eq!(t.match_index, 1);
    }

    #[test]
    fn not_buffered_without_sync_or_waiter() {
        let mut t = TabInput::default();
        t.feed("lost");
        assert!(t.buf.is_empty());
        t.waiters = 1;
        t.feed("kept");
        assert_eq!(t.buf, "kept");
    }

    #[test]
    fn escape_filter_strips_sequences_across_chunks() {
        let mut f = EscFilter::default();
        let a = f.filter("a\x1b[0");
        let b = f.filter("1;32mb\x1b]0;title\x07c\x1b(Bd\x07\r\n");
        assert_eq!(a + &b, "abcd\r\n");
    }
}
