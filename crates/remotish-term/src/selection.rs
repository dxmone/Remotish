//! Markering av text (inklusive scrollbufferten) och extrahering för kopiering.

use crate::term::Terminal;

/// Position i terminalens text: absolut rad (0 = äldsta raden i scrollbufferten) och kolumn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Point {
    pub line: usize,
    pub col: usize,
}

impl Point {
    pub fn new(line: usize, col: usize) -> Point {
        Point { line, col }
    }
}

/// En markering från `anchor` (där musen trycktes ned) till `head` (aktuell position).
/// Båda ändpunkterna ingår.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Point,
    pub head: Point,
}

impl Selection {
    pub fn start(&self) -> Point {
        self.anchor.min(self.head)
    }

    pub fn end(&self) -> Point {
        self.anchor.max(self.head)
    }

    /// Sant om cellen (line, col) ingår i markeringen.
    pub fn contains(&self, line: usize, col: usize) -> bool {
        let p = Point { line, col };
        p >= self.start() && p <= self.end()
    }

    /// Flyttar markeringen uppåt när den äldsta raden i scrollbufferten kastas.
    /// Returnerar falskt om markeringen helt försvann.
    pub(crate) fn shift_up(&mut self, n: usize) -> bool {
        if self.end().line < n {
            return false;
        }
        for p in [&mut self.anchor, &mut self.head] {
            if p.line < n {
                *p = Point { line: 0, col: 0 };
            } else {
                p.line -= n;
            }
        }
        true
    }
}

fn is_word_char(c: char) -> bool {
    !c.is_whitespace() && !"()[]{}<>'\"`|;,".contains(c)
}

impl Terminal {
    /// Sätter markeringen (ändpunkterna ingår, ordningen spelar ingen roll).
    pub fn set_selection(&mut self, anchor: Point, head: Point) {
        self.selection = Some(Selection { anchor, head });
    }

    /// Uppdaterar markeringens rörliga ände.
    pub fn extend_selection(&mut self, head: Point) {
        if let Some(sel) = self.selection.as_mut() {
            sel.head = head;
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub fn selection(&self) -> Option<Selection> {
        self.selection
    }

    /// Markerar ordet vid `p` (t.ex. vid dubbelklick).
    pub fn select_word(&mut self, p: Point) {
        let Some(row) = self.line(p.line) else {
            return;
        };
        let cells = row.cells();
        if cells.is_empty() {
            return;
        }
        let mut col = p.col.min(cells.len() - 1);
        while col > 0 && cells[col].is_wide_continuation() {
            col -= 1;
        }
        if !is_word_char(cells[col].ch) {
            self.set_selection(Point::new(p.line, col), Point::new(p.line, col));
            return;
        }
        let mut start = col;
        while start > 0 {
            let c = cells[start - 1];
            if c.is_wide_continuation() || is_word_char(c.ch) {
                start -= 1;
            } else {
                break;
            }
        }
        let mut end = col;
        while end + 1 < cells.len() {
            let c = cells[end + 1];
            if c.is_wide_continuation() || is_word_char(c.ch) {
                end += 1;
            } else {
                break;
            }
        }
        self.set_selection(Point::new(p.line, start), Point::new(p.line, end));
    }

    /// Markerad text, eller `None` om inget är markerat.
    pub fn selection_text(&self) -> Option<String> {
        let sel = self.selection?;
        Some(self.text_between(sel.start(), sel.end()))
    }

    /// Text mellan två punkter (båda inkluderade).
    ///
    /// Mjukbrutna rader (autowrap) slås ihop utan radbrytning; övriga rader
    /// trimmas på avslutande blanktecken och avslutas med `\n`.
    pub fn text_between(&self, a: Point, b: Point) -> String {
        let (start, end) = (a.min(b), a.max(b));
        let mut out = String::new();
        let last_line = end.line.min(self.total_lines().saturating_sub(1));
        for line in start.line..=last_line {
            let Some(row) = self.line(line) else {
                break;
            };
            let cells = row.cells();
            let from = if line == start.line { start.col } else { 0 };
            let to = if line == end.line {
                (end.col + 1).min(cells.len())
            } else {
                cells.len()
            };
            let mut text = String::new();
            if from < to {
                for c in &cells[from..to] {
                    if !c.is_wide_continuation() {
                        text.push(c.ch);
                    }
                }
            }
            let is_last = line == last_line;
            let joined = row.is_wrapped() && to == cells.len();
            if joined && !is_last {
                out.push_str(&text);
            } else {
                out.push_str(text.trim_end_matches(' '));
                if !is_last {
                    out.push('\n');
                }
            }
        }
        out
    }
}
