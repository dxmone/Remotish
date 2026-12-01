//! Terminalens tillståndsmaskin: rutnät, markör, lägen och tolkning av escape-sekvenser.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar;
use vte::{Params, Parser, Perform};

use crate::cell::{Cell, Color, Row, Style};
use crate::log::LogWriter;
use crate::selection::{Point, Selection};

/// Standardstorlek på scrollbufferten (antal rader).
pub const DEFAULT_SCROLLBACK: usize = 10_000;

/// Markörens form (DECSCUSR).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

/// Musrapporteringsläge som fjärrprogrammet begärt (spåras, men widgeten rapporterar inte mus).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseMode {
    #[default]
    Off,
    /// 1000: knapptryck.
    Click,
    /// 1002: knapptryck och drag.
    Drag,
    /// 1003: all rörelse.
    Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Charset {
    Ascii,
    DecSpecial,
}

#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
    row: usize,
    col: usize,
    /// Väntande radbrytning: markören står i sista kolumnen efter ett utskrivet tecken.
    pending_wrap: bool,
}

#[derive(Clone, Copy, Debug)]
struct SavedCursor {
    cursor: Cursor,
    style: Style,
    origin: bool,
    autowrap: bool,
    charsets: [Charset; 2],
    active_charset: usize,
}

#[derive(Clone, Copy, Debug)]
struct Modes {
    autowrap: bool,
    origin: bool,
    insert: bool,
    linefeed_newline: bool,
    app_cursor: bool,
    app_keypad: bool,
    bracketed_paste: bool,
    cursor_visible: bool,
    focus_events: bool,
    mouse: MouseMode,
    sgr_mouse: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Modes {
            autowrap: true,
            origin: false,
            insert: false,
            linefeed_newline: false,
            app_cursor: false,
            app_keypad: false,
            bracketed_paste: false,
            cursor_visible: true,
            focus_events: false,
            mouse: MouseMode::Off,
            sgr_mouse: false,
        }
    }
}

/// Terminalemulator (xterm-kompatibel delmängd).
///
/// Mata in mottagna bytes med [`Terminal::feed`] och hämta svar som ska skickas
/// tillbaka (t.ex. markörpositionsrapporter) med [`Terminal::take_responses`].
pub struct Terminal {
    parser: Parser,
    cols: usize,
    rows: usize,
    primary: Vec<Row>,
    alternate: Vec<Row>,
    alt_active: bool,
    scrollback: VecDeque<Row>,
    scrollback_limit: usize,
    cursor: Cursor,
    style: Style,
    saved: [Option<SavedCursor>; 2],
    scroll_top: usize,
    scroll_bottom: usize,
    tabs: Vec<bool>,
    modes: Modes,
    charsets: [Charset; 2],
    active_charset: usize,
    cursor_shape: CursorShape,
    title: String,
    title_changed: bool,
    bell: bool,
    responses: Vec<u8>,
    c1_8bit: bool,
    /// Wyse 60-sidor: sparade sidor (rutnät och markör), den som visas och antalet definierade
    /// sidor (2, eller 3 i economy 80-column mode; WY-60 Programmer's Guide, tabell 4-2).
    pages: Vec<Option<(Vec<Row>, Cursor)>>,
    page: usize,
    page_count: usize,
    page_switched: bool,
    last_char: Option<char>,
    display_offset: usize,
    pub(crate) selection: Option<Selection>,
    logger: Option<LogWriter>,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terminal")
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("cursor", &self.cursor)
            .field("alt_active", &self.alt_active)
            .field("scrollback", &self.scrollback.len())
            .finish_non_exhaustive()
    }
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|c| c % 8 == 0 && c != 0).collect()
}

impl Terminal {
    /// Skapar en terminal med standardstorlek på scrollbufferten.
    pub fn new(cols: u16, rows: u16) -> Terminal {
        Terminal::with_scrollback(cols, rows, DEFAULT_SCROLLBACK)
    }

    /// Skapar en terminal med angiven storlek på scrollbufferten (antal rader).
    pub fn with_scrollback(cols: u16, rows: u16, scrollback_limit: usize) -> Terminal {
        let cols = (cols as usize).max(1);
        let rows = (rows as usize).max(1);
        Terminal {
            parser: Parser::new(),
            cols,
            rows,
            primary: vec![Row::new(cols, Style::default()); rows],
            alternate: vec![Row::new(cols, Style::default()); rows],
            alt_active: false,
            scrollback: VecDeque::new(),
            scrollback_limit,
            cursor: Cursor::default(),
            style: Style::default(),
            saved: [None, None],
            scroll_top: 0,
            scroll_bottom: rows - 1,
            tabs: default_tabs(cols),
            modes: Modes::default(),
            charsets: [Charset::Ascii; 2],
            active_charset: 0,
            cursor_shape: CursorShape::default(),
            title: String::new(),
            title_changed: false,
            bell: false,
            responses: Vec::new(),
            c1_8bit: false,
            pages: Vec::new(),
            page: 0,
            page_count: crate::wyse::DEFAULT_PAGES,
            page_switched: false,
            last_char: None,
            display_offset: 0,
            selection: None,
            logger: None,
        }
    }

    // ------------------------------------------------------------------
    // Publikt API
    // ------------------------------------------------------------------

    /// Matar in mottagna bytes (godtyckligt uppdelade; delade sekvenser hanteras).
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut parser = std::mem::take(&mut self.parser);
        parser.advance(&mut Performer(self), bytes);
        self.parser = parser;
        if let Some(l) = self.logger.as_mut() {
            l.flush_quiet();
        }
    }

    /// Tar ut väntande svar (DSR/DA m.m.) som ska skickas till fjärrsidan.
    pub fn take_responses(&mut self) -> Vec<u8> {
        let r = std::mem::take(&mut self.responses);
        crate::emulation::to_c1(&r, self.c1_8bit)
    }

    /// Wyse 60: sidan som visas (0–1, 0–2 i economy 80-column mode).
    pub fn page(&self) -> usize {
        self.page
    }

    /// Sant (en gång) när en Wyse 60-sida bytts: webbvyn ska ritas om med [`Terminal::repaint`].
    pub fn take_page_switched(&mut self) -> bool {
        std::mem::take(&mut self.page_switched)
    }

    /// Byter sida: den visade sidan sparas och den nya (tom första gången) tas fram, med sin markör.
    fn switch_page(&mut self, to: usize) {
        if to == self.page || to >= self.page_count.min(crate::wyse::PAGES) {
            return;
        }
        if self.pages.len() < crate::wyse::PAGES {
            self.pages.resize(crate::wyse::PAGES, None);
        }
        let blank = vec![self.blank_row(); self.rows];
        let (grid, cursor) = self.pages[to].take().filter(|(g, _)| g.len() == self.rows && g.first().is_none_or(|r| r.cells.len() == self.cols)).unwrap_or((blank, Cursor::default()));
        let old = std::mem::replace(self.grid_mut(), grid);
        self.pages[self.page] = Some((old, self.cursor));
        self.cursor = cursor;
        self.page = to;
        self.page_switched = true;
    }

    /// Wyse 60 `ESC w length`, `ESC e F`/`ESC e G`: minnet delas om i `count` sidor, alla sidor
    /// töms och sida 0 visas med markören hemma (Programmer's Guide, "Defining a Page").
    fn define_pages(&mut self, count: usize) {
        self.pages.clear();
        self.page_count = count.clamp(1, crate::wyse::PAGES);
        let blank = vec![self.blank_row(); self.rows];
        *self.grid_mut() = blank;
        self.cursor = Cursor::default();
        self.page = 0;
        self.page_switched = true;
    }

    /// Xterm-ström som ritar om hela skärmen (text, färger, attribut och markör) från rutnätet.
    pub fn repaint(&self) -> Vec<u8> {
        let mut s = String::from("\x1b[0m\x1b[H\x1b[2J");
        for (r, row) in self.grid().iter().enumerate() {
            s.push_str(&format!("\x1b[{};1H", r + 1));
            let mut last = Style::default();
            for cell in row.cells.iter().filter(|c| !c.is_wide_continuation()) {
                if cell.style != last {
                    s.push_str(&sgr_for(&cell.style));
                    last = cell.style;
                }
                s.push(cell.ch);
            }
            s.push_str("\x1b[0m");
        }
        s.push_str(&format!("\x1b[{};{}H", self.cursor.row + 1, self.cursor.col + 1));
        s.into_bytes()
    }

    /// S8C1T (VT220/VT320): svar skickas med 8-bitars C1 (`CSI` = 0x9B).
    pub fn set_c1_8bit(&mut self, on: bool) {
        self.c1_8bit = on;
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Markörens rad (0-baserad, på den aktiva skärmen).
    pub fn cursor_row(&self) -> usize {
        self.cursor.row
    }

    /// Markörens kolumn (0-baserad).
    pub fn cursor_col(&self) -> usize {
        self.cursor.col
    }

    /// Sant om markören väntar på radbrytning (står efter sista kolumnen).
    pub fn pending_wrap(&self) -> bool {
        self.cursor.pending_wrap
    }

    pub fn cursor_visible(&self) -> bool {
        self.modes.cursor_visible
    }

    pub fn cursor_shape(&self) -> CursorShape {
        self.cursor_shape
    }

    /// Aktuell SGR-stil för nya tecken.
    pub fn current_style(&self) -> Style {
        self.style
    }

    /// DECCKM: applikationsläge för piltangenter.
    pub fn app_cursor(&self) -> bool {
        self.modes.app_cursor
    }

    /// DECKPAM/DECKPNM: applikationsläge för numeriskt tangentbord.
    pub fn app_keypad(&self) -> bool {
        self.modes.app_keypad
    }

    /// Läge 2004: inklistrad text ska omslutas av `ESC[200~` / `ESC[201~`.
    pub fn bracketed_paste(&self) -> bool {
        self.modes.bracketed_paste
    }

    pub fn autowrap(&self) -> bool {
        self.modes.autowrap
    }

    pub fn origin_mode(&self) -> bool {
        self.modes.origin
    }

    pub fn insert_mode(&self) -> bool {
        self.modes.insert
    }

    pub fn mouse_mode(&self) -> MouseMode {
        self.modes.mouse
    }

    pub fn sgr_mouse(&self) -> bool {
        self.modes.sgr_mouse
    }

    pub fn focus_events(&self) -> bool {
        self.modes.focus_events
    }

    /// Sant om alternativ skärm (1049/47/1047) är aktiv.
    pub fn alt_screen_active(&self) -> bool {
        self.alt_active
    }

    /// Scrollregion (DECSTBM) som (översta, nedersta) rad, 0-baserat och inklusivt.
    pub fn scroll_region(&self) -> (usize, usize) {
        (self.scroll_top, self.scroll_bottom)
    }

    /// Fönstertitel satt via OSC 0/2.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Sant (en gång) om titeln ändrats sedan förra anropet.
    pub fn take_title_changed(&mut self) -> bool {
        std::mem::take(&mut self.title_changed)
    }

    /// Sant (en gång) om BEL tagits emot sedan förra anropet.
    pub fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.bell)
    }

    /// Rad på den aktiva skärmen.
    pub fn screen_row(&self, row: usize) -> &Row {
        &self.grid()[row]
    }

    /// Cell på den aktiva skärmen.
    pub fn cell(&self, row: usize, col: usize) -> &Cell {
        &self.grid()[row].cells[col]
    }

    /// Den aktiva skärmens text (utan scrollbuffert), rader trimmade och åtskilda med `\n`.
    pub fn screen_text(&self) -> String {
        let lines: Vec<String> = self.grid().iter().map(Row::text).collect();
        lines.join("\n")
    }

    /// Text för en rad på den aktiva skärmen.
    pub fn row_text(&self, row: usize) -> String {
        self.grid()[row].text()
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    pub fn scrollback_limit(&self) -> usize {
        self.scrollback_limit
    }

    pub fn set_scrollback_limit(&mut self, limit: usize) {
        self.scrollback_limit = limit;
        while self.scrollback.len() > limit {
            self.drop_oldest_scrollback();
        }
        self.display_offset = self.display_offset.min(self.scrollback.len());
    }

    /// Totalt antal adresserbara rader: scrollbuffert + skärm.
    pub fn total_lines(&self) -> usize {
        self.scrollback.len() + self.rows
    }

    /// Rad via absolut index (0 = äldsta raden i scrollbufferten).
    pub fn line(&self, line: usize) -> Option<&Row> {
        let sb = self.scrollback.len();
        if line < sb {
            self.scrollback.get(line)
        } else {
            self.grid().get(line - sb)
        }
    }

    /// Antal rader som visningen är bakåtscrollad i scrollbufferten (0 = längst ned).
    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    /// Absolut radindex för den översta synliga raden.
    pub fn first_visible_line(&self) -> usize {
        self.scrollback.len() - self.display_offset
    }

    /// Synlig rad `row` (0..rows) med hänsyn till bakåtscrollning.
    pub fn visible_row(&self, row: usize) -> &Row {
        let abs = self.first_visible_line() + row;
        self.line(abs).expect("rad inom skärmen")
    }

    /// Scrollar visningen; positivt `delta` går bakåt i historiken.
    pub fn scroll_display(&mut self, delta: isize) {
        let max = if self.alt_active {
            0
        } else {
            self.scrollback.len()
        };
        let new = (self.display_offset as isize + delta).clamp(0, max as isize);
        self.display_offset = new as usize;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.display_offset = 0;
    }

    /// Kopplar in (eller ur) en sessionslogger. Returnerar den tidigare.
    pub fn set_logger(&mut self, logger: Option<LogWriter>) -> Option<LogWriter> {
        std::mem::replace(&mut self.logger, logger)
    }

    pub fn logger_mut(&mut self) -> Option<&mut LogWriter> {
        self.logger.as_mut()
    }

    /// Ändrar storlek utan omflödning: rader trunkeras eller fylls ut.
    ///
    /// Krymper höjden flyttas rader ovanför markören till scrollbufferten;
    /// växer den hämtas rader tillbaka från scrollbufferten.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = (cols as usize).max(1);
        let rows = (rows as usize).max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        // Kolumner.
        if cols != self.cols {
            for row in self.primary.iter_mut().chain(self.alternate.iter_mut()) {
                row.resize(cols);
            }
            let old = std::mem::take(&mut self.tabs);
            self.tabs = (0..cols)
                .map(|c| old.get(c).copied().unwrap_or(c % 8 == 0 && c != 0))
                .collect();
            self.cols = cols;
        }
        // Rader.
        if rows != self.rows {
            let old_rows = self.rows;
            // Primär skärm.
            let mut prim_cursor = if self.alt_active {
                self.saved[0].map(|s| s.cursor.row).unwrap_or(0)
            } else {
                self.cursor.row
            };
            if rows < old_rows {
                let mut excess = old_rows - rows;
                while excess > 0 && self.primary.len() - 1 > prim_cursor {
                    self.primary.pop();
                    excess -= 1;
                }
                for _ in 0..excess {
                    let r = self.primary.remove(0);
                    self.push_scrollback(r);
                    prim_cursor = prim_cursor.saturating_sub(1);
                }
            } else {
                let mut need = rows - old_rows;
                if !self.alt_active {
                    while need > 0 && self.display_offset == 0 {
                        let Some(r) = self.scrollback.pop_back() else {
                            break;
                        };
                        let mut r = r;
                        r.resize(cols);
                        self.primary.insert(0, r);
                        prim_cursor += 1;
                        need -= 1;
                    }
                }
                for _ in 0..need {
                    self.primary.push(Row::new(cols, Style::default()));
                }
            }
            // Alternativ skärm (ingen scrollbuffert).
            let mut alt_cursor = if self.alt_active {
                self.cursor.row
            } else {
                self.saved[1].map(|s| s.cursor.row).unwrap_or(0)
            };
            if rows < old_rows {
                let mut excess = old_rows - rows;
                while excess > 0 && self.alternate.len() - 1 > alt_cursor {
                    self.alternate.pop();
                    excess -= 1;
                }
                for _ in 0..excess {
                    self.alternate.remove(0);
                    alt_cursor = alt_cursor.saturating_sub(1);
                }
            } else {
                for _ in old_rows..rows {
                    self.alternate.push(Row::new(cols, Style::default()));
                }
            }
            if self.alt_active {
                self.cursor.row = alt_cursor;
                if let Some(s) = self.saved[0].as_mut() {
                    s.cursor.row = prim_cursor;
                }
            } else {
                self.cursor.row = prim_cursor;
                if let Some(s) = self.saved[1].as_mut() {
                    s.cursor.row = alt_cursor;
                }
            }
            self.rows = rows;
        }
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.cursor.row = self.cursor.row.min(rows - 1);
        self.cursor.col = self.cursor.col.min(cols - 1);
        self.cursor.pending_wrap = false;
        for s in self.saved.iter_mut().flatten() {
            s.cursor.row = s.cursor.row.min(rows - 1);
            s.cursor.col = s.cursor.col.min(cols - 1);
        }
        self.display_offset = self.display_offset.min(self.scrollback.len());
        if let Some(sel) = self.selection
            && sel.end().line >= self.total_lines()
        {
            self.selection = None;
        }
    }

    /// Fullständig återställning (RIS). Scrollbufferten och loggern behålls.
    pub fn reset(&mut self) {
        let scrollback = std::mem::take(&mut self.scrollback);
        let logger = self.logger.take();
        let limit = self.scrollback_limit;
        *self = Terminal::with_scrollback(self.cols as u16, self.rows as u16, limit);
        self.scrollback = scrollback;
        self.logger = logger;
    }

    // ------------------------------------------------------------------
    // Interna hjälpfunktioner
    // ------------------------------------------------------------------

    pub(crate) fn grid(&self) -> &Vec<Row> {
        if self.alt_active {
            &self.alternate
        } else {
            &self.primary
        }
    }

    fn grid_mut(&mut self) -> &mut Vec<Row> {
        if self.alt_active {
            &mut self.alternate
        } else {
            &mut self.primary
        }
    }

    fn blank_row(&self) -> Row {
        Row::new(self.cols, self.style.erased())
    }

    fn blank_cell(&self) -> Cell {
        Cell::blank(self.style.erased())
    }

    fn drop_oldest_scrollback(&mut self) {
        self.scrollback.pop_front();
        if let Some(sel) = self.selection.as_mut()
            && !sel.shift_up(1)
        {
            self.selection = None;
        }
    }

    fn push_scrollback(&mut self, row: Row) {
        if self.scrollback_limit == 0 {
            return;
        }
        if self.scrollback.len() >= self.scrollback_limit {
            self.drop_oldest_scrollback();
        }
        self.scrollback.push_back(row);
        if self.display_offset > 0 {
            self.display_offset = (self.display_offset + 1).min(self.scrollback.len());
        }
    }

    fn log_char(&mut self, c: char) {
        if let Some(l) = self.logger.as_mut() {
            l.write_char(c);
        }
    }

    fn log_newline(&mut self) {
        if let Some(l) = self.logger.as_mut() {
            l.newline();
        }
    }

    /// Scrollar regionen [top, bottom] uppåt `n` rader.
    fn scroll_up_region(&mut self, top: usize, bottom: usize, n: usize) {
        let n = n.min(bottom + 1 - top);
        let to_history = top == 0 && !self.alt_active;
        for _ in 0..n {
            let blank = self.blank_row();
            let grid = self.grid_mut();
            let line = grid.remove(top);
            grid.insert(bottom, blank);
            if to_history {
                self.push_scrollback(line);
            }
        }
    }

    /// Scrollar regionen [top, bottom] nedåt `n` rader.
    fn scroll_down_region(&mut self, top: usize, bottom: usize, n: usize) {
        let n = n.min(bottom + 1 - top);
        for _ in 0..n {
            let blank = self.blank_row();
            let grid = self.grid_mut();
            grid.remove(bottom);
            grid.insert(top, blank);
        }
    }

    /// IND: flytta ned en rad, scrolla vid regionens nederkant.
    fn index(&mut self) {
        if self.cursor.row == self.scroll_bottom {
            self.scroll_up_region(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
        }
        self.cursor.pending_wrap = false;
    }

    /// RI: flytta upp en rad, scrolla vid regionens överkant.
    fn reverse_index(&mut self) {
        if self.cursor.row == self.scroll_top {
            self.scroll_down_region(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor.row > 0 {
            self.cursor.row -= 1;
        }
        self.cursor.pending_wrap = false;
    }

    /// Tar bort halva breda tecken som berörs om cellen (row, col) skrivs över.
    fn clear_wide_at(&mut self, row: usize, col: usize) {
        let cols = self.cols;
        let cells = &mut self.grid_mut()[row].cells;
        let c = cells[col];
        if c.width == 0 && col > 0 {
            let s = cells[col - 1].style;
            cells[col - 1] = Cell::blank(s);
            cells[col] = Cell::blank(c.style);
        } else if c.width == 2 && col + 1 < cols {
            let s = cells[col + 1].style;
            cells[col + 1] = Cell::blank(s);
        }
    }

    fn map_charset(&self, c: char) -> char {
        if self.charsets[self.active_charset] != Charset::DecSpecial {
            return c;
        }
        match c {
            '`' => '◆',
            'a' => '▒',
            'b' => '␉',
            'c' => '␌',
            'd' => '␍',
            'e' => '␊',
            'f' => '°',
            'g' => '±',
            'h' => '␤',
            'i' => '␋',
            'j' => '┘',
            'k' => '┐',
            'l' => '┌',
            'm' => '└',
            'n' => '┼',
            'o' => '⎺',
            'p' => '⎻',
            'q' => '─',
            'r' => '⎼',
            's' => '⎽',
            't' => '├',
            'u' => '┤',
            'v' => '┴',
            'w' => '┬',
            'x' => '│',
            'y' => '≤',
            'z' => '≥',
            '{' => 'π',
            '|' => '≠',
            '}' => '£',
            '~' => '·',
            _ => c,
        }
    }

    fn print(&mut self, c: char) {
        let c = self.map_charset(c);
        let w = match c.width() {
            Some(w) if w > 0 => w,
            // Kontrolltecken och kombinerande tecken (bredd 0) stöds inte i rutnätet.
            _ => return,
        };
        let cols = self.cols;
        if self.cursor.pending_wrap {
            if self.modes.autowrap {
                let row = self.cursor.row;
                self.grid_mut()[row].wrapped = true;
                self.index();
                self.cursor.col = 0;
            }
            self.cursor.pending_wrap = false;
        }
        if w == 2 && self.cursor.col + 1 >= cols {
            if cols < 2 {
                return;
            }
            if self.modes.autowrap {
                let (row, col) = (self.cursor.row, self.cursor.col);
                self.clear_wide_at(row, col);
                let blank = self.blank_cell();
                let grid = self.grid_mut();
                grid[row].cells[col] = blank;
                grid[row].wrapped = true;
                self.index();
                self.cursor.col = 0;
            } else {
                self.cursor.col = cols - 2;
            }
        }
        let (row, col) = (self.cursor.row, self.cursor.col);
        if self.modes.insert {
            self.insert_chars(w);
        }
        self.clear_wide_at(row, col);
        if w == 2 {
            self.clear_wide_at(row, col + 1);
        }
        let style = self.style;
        let cells = &mut self.grid_mut()[row].cells;
        cells[col] = Cell {
            ch: c,
            style,
            width: w as u8,
        };
        if w == 2 {
            cells[col + 1] = Cell {
                ch: ' ',
                style,
                width: 0,
            };
        }
        let next = col + w;
        if next >= cols {
            self.cursor.col = cols - 1;
            self.cursor.pending_wrap = self.modes.autowrap;
        } else {
            self.cursor.col = next;
        }
        self.last_char = Some(c);
        self.log_char(c);
    }

    fn insert_chars(&mut self, n: usize) {
        let (row, col, cols) = (self.cursor.row, self.cursor.col, self.cols);
        let n = n.min(cols - col);
        let blank = self.blank_cell();
        self.clear_wide_at(row, col);
        let r = &mut self.grid_mut()[row];
        for _ in 0..n {
            r.cells.insert(col, blank);
        }
        r.cells.truncate(cols);
        r.fix_wide();
    }

    fn delete_chars(&mut self, n: usize) {
        let (row, col, cols) = (self.cursor.row, self.cursor.col, self.cols);
        let n = n.min(cols - col);
        let blank = self.blank_cell();
        self.clear_wide_at(row, col);
        let r = &mut self.grid_mut()[row];
        r.cells.drain(col..col + n);
        r.cells.resize(cols, blank);
        r.fix_wide();
    }

    fn erase_chars(&mut self, n: usize) {
        let (row, col, cols) = (self.cursor.row, self.cursor.col, self.cols);
        let end = (col + n).min(cols);
        let blank = self.blank_cell();
        let r = &mut self.grid_mut()[row];
        for c in &mut r.cells[col..end] {
            *c = blank;
        }
        r.fix_wide();
    }

    fn erase_in_line(&mut self, mode: u16) {
        self.erase_in_line_sel(mode, false);
    }

    /// EL, eller DECSEL (`selective`): selektiv radering lämnar skyddade tecken (DECSCA).
    fn erase_in_line_sel(&mut self, mode: u16, selective: bool) {
        let (row, col, cols) = (self.cursor.row, self.cursor.col, self.cols);
        let blank = self.blank_cell();
        let r = &mut self.grid_mut()[row];
        let range = match mode {
            0 => {
                r.wrapped = false;
                col..cols
            }
            1 => 0..col + 1,
            2 => {
                r.wrapped = false;
                0..cols
            }
            _ => return,
        };
        for c in &mut r.cells[range] {
            if !(selective && c.style.protected) {
                *c = blank;
            }
        }
        r.fix_wide();
    }

    /// DECSED: raderar som ED men lämnar tecken som skyddats med DECSCA.
    fn selective_erase_in_display(&mut self, mode: u16) {
        let row = self.cursor.row;
        let rows: Vec<usize> = match mode {
            0 => (row + 1..self.rows).collect(),
            1 => (0..row).collect(),
            2 => (0..self.rows).collect(),
            _ => return,
        };
        if mode != 2 {
            self.erase_in_line_sel(mode, true);
        }
        let blank = self.blank_cell();
        for r in rows {
            let line = &mut self.grid_mut()[r];
            for c in &mut line.cells {
                if !c.style.protected {
                    *c = blank;
                }
            }
            line.fix_wide();
        }
    }

    fn erase_in_display(&mut self, mode: u16) {
        let row = self.cursor.row;
        let blank = self.blank_row();
        match mode {
            0 => {
                self.erase_in_line(0);
                for r in &mut self.grid_mut()[row + 1..] {
                    *r = blank.clone();
                }
            }
            1 => {
                self.erase_in_line(1);
                for r in &mut self.grid_mut()[..row] {
                    *r = blank.clone();
                }
            }
            2 => {
                for r in self.grid_mut().iter_mut() {
                    *r = blank.clone();
                }
            }
            3 => {
                self.scrollback.clear();
                self.display_offset = 0;
                self.selection = None;
            }
            _ => {}
        }
    }

    fn insert_lines(&mut self, n: usize) {
        let row = self.cursor.row;
        if row < self.scroll_top || row > self.scroll_bottom {
            return;
        }
        self.scroll_down_region(row, self.scroll_bottom, n);
        self.cursor.col = 0;
        self.cursor.pending_wrap = false;
    }

    fn delete_lines(&mut self, n: usize) {
        let row = self.cursor.row;
        if row < self.scroll_top || row > self.scroll_bottom {
            return;
        }
        let n = n.min(self.scroll_bottom + 1 - row);
        for _ in 0..n {
            let blank = self.blank_row();
            let bottom = self.scroll_bottom;
            let grid = self.grid_mut();
            grid.remove(row);
            grid.insert(bottom, blank);
        }
        self.cursor.col = 0;
        self.cursor.pending_wrap = false;
    }

    /// Flyttar markören absolut; `row` tolkas relativt scrollregionen i origin-läge.
    fn goto(&mut self, row: usize, col: usize) {
        let (min_row, max_row) = if self.modes.origin {
            (self.scroll_top, self.scroll_bottom)
        } else {
            (0, self.rows - 1)
        };
        self.cursor.row = (min_row + row).min(max_row);
        self.cursor.col = col.min(self.cols - 1);
        self.cursor.pending_wrap = false;
    }

    fn goto_row(&mut self, row: usize) {
        let col = self.cursor.col;
        self.goto(row, col);
    }

    fn goto_col(&mut self, col: usize) {
        self.cursor.col = col.min(self.cols - 1);
        self.cursor.pending_wrap = false;
    }

    fn move_up(&mut self, n: usize) {
        let min = if self.cursor.row >= self.scroll_top {
            self.scroll_top
        } else {
            0
        };
        self.cursor.row = self.cursor.row.saturating_sub(n).max(min);
        self.cursor.pending_wrap = false;
    }

    fn move_down(&mut self, n: usize) {
        let max = if self.cursor.row <= self.scroll_bottom {
            self.scroll_bottom
        } else {
            self.rows - 1
        };
        self.cursor.row = (self.cursor.row + n).min(max);
        self.cursor.pending_wrap = false;
    }

    fn tab_forward(&mut self, n: usize) {
        for _ in 0..n {
            let mut c = self.cursor.col + 1;
            while c < self.cols && !self.tabs[c] {
                c += 1;
            }
            self.cursor.col = c.min(self.cols - 1);
        }
        self.cursor.pending_wrap = false;
    }

    fn tab_backward(&mut self, n: usize) {
        for _ in 0..n {
            let mut c = self.cursor.col;
            while c > 0 {
                c -= 1;
                if self.tabs[c] {
                    break;
                }
            }
            self.cursor.col = c;
        }
        self.cursor.pending_wrap = false;
    }

    fn save_cursor(&mut self) {
        self.saved[self.alt_active as usize] = Some(SavedCursor {
            cursor: self.cursor,
            style: self.style,
            origin: self.modes.origin,
            autowrap: self.modes.autowrap,
            charsets: self.charsets,
            active_charset: self.active_charset,
        });
    }

    fn restore_cursor(&mut self) {
        match self.saved[self.alt_active as usize] {
            Some(s) => {
                self.cursor = s.cursor;
                self.cursor.row = self.cursor.row.min(self.rows - 1);
                self.cursor.col = self.cursor.col.min(self.cols - 1);
                self.style = s.style;
                self.modes.origin = s.origin;
                self.modes.autowrap = s.autowrap;
                self.charsets = s.charsets;
                self.active_charset = s.active_charset;
            }
            None => {
                self.cursor = Cursor::default();
                self.style = Style::default();
                self.modes.origin = false;
                self.charsets = [Charset::Ascii; 2];
                self.active_charset = 0;
            }
        }
    }

    fn set_alt_screen(&mut self, on: bool, clear: bool) {
        if on == self.alt_active {
            return;
        }
        if on {
            self.alt_active = true;
            if clear {
                let blank = self.blank_row();
                for r in self.alternate.iter_mut() {
                    *r = blank.clone();
                }
            }
        } else {
            if clear {
                let blank = self.blank_row();
                for r in self.alternate.iter_mut() {
                    *r = blank.clone();
                }
            }
            self.alt_active = false;
        }
        self.display_offset = 0;
        self.selection = None;
        self.cursor.pending_wrap = false;
    }

    fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.modes.app_cursor = on,
            6 => {
                self.modes.origin = on;
                self.goto(0, 0);
            }
            7 => {
                self.modes.autowrap = on;
                if !on {
                    self.cursor.pending_wrap = false;
                }
            }
            25 => self.modes.cursor_visible = on,
            47 => self.set_alt_screen(on, false),
            1047 => self.set_alt_screen(on, !on),
            1048 => {
                if on {
                    self.save_cursor()
                } else {
                    self.restore_cursor()
                }
            }
            1049 => {
                if on {
                    self.save_cursor();
                    self.set_alt_screen(true, true);
                } else {
                    self.set_alt_screen(false, false);
                    self.restore_cursor();
                }
            }
            1000 => self.modes.mouse = if on { MouseMode::Click } else { MouseMode::Off },
            1002 => self.modes.mouse = if on { MouseMode::Drag } else { MouseMode::Off },
            1003 => {
                self.modes.mouse = if on {
                    MouseMode::Motion
                } else {
                    MouseMode::Off
                }
            }
            1004 => self.modes.focus_events = on,
            1006 => self.modes.sgr_mouse = on,
            2004 => self.modes.bracketed_paste = on,
            _ => {}
        }
    }

    fn set_ansi_mode(&mut self, mode: u16, on: bool) {
        match mode {
            4 => self.modes.insert = on,
            20 => self.modes.linefeed_newline = on,
            _ => {}
        }
    }

    fn sgr(&mut self, params: &Params) {
        // DECSCA-skyddet påverkas inte av SGR (inte heller av SGR 0).
        let protected = self.style.protected;
        self.sgr_inner(params);
        self.style.protected = protected;
    }

    fn sgr_inner(&mut self, params: &Params) {
        let groups: Vec<&[u16]> = params.iter().collect();
        if groups.is_empty() {
            self.style = Style::default();
            return;
        }
        let mut i = 0;
        while i < groups.len() {
            let g = groups[i];
            let code = g[0];
            match code {
                0 => self.style = Style::default(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                3 => self.style.italic = true,
                4 => self.style.underline = g.get(1).is_none_or(|&s| s != 0),
                5 | 6 => {}
                7 => self.style.inverse = true,
                8 => self.style.hidden = true,
                9 => self.style.strikethrough = true,
                21 => self.style.underline = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                28 => self.style.hidden = false,
                29 => self.style.strikethrough = false,
                30..=37 => self.style.fg = Color::Indexed((code - 30) as u8),
                39 => self.style.fg = Color::Default,
                40..=47 => self.style.bg = Color::Indexed((code - 40) as u8),
                49 => self.style.bg = Color::Default,
                90..=97 => self.style.fg = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => self.style.bg = Color::Indexed((code - 100 + 8) as u8),
                38 | 48 | 58 => {
                    let color = if g.len() > 1 {
                        // Kolonform: 38:5:n eller 38:2:[cs:]r:g:b
                        parse_extended_color(&g[1..])
                    } else {
                        // Semikolonform: 38;5;n eller 38;2;r;g;b
                        let rest: Vec<u16> = groups[i + 1..].iter().map(|s| s[0]).collect();
                        let (color, used) = parse_extended_color_semicolon(&rest);
                        i += used;
                        color
                    };
                    if let Some(color) = color {
                        match code {
                            38 => self.style.fg = color,
                            48 => self.style.bg = color,
                            _ => {} // Understrykningsfärg stöds inte.
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn csi(&mut self, params: &Params, intermediates: &[u8], action: char) {
        let p: Vec<u16> = params.iter().map(|s| s[0]).collect();
        // Parameter med standardvärde; 0 räknas som standard.
        let arg = |i: usize, def: usize| -> usize {
            match p.get(i) {
                Some(&0) | None => def,
                Some(&v) => v as usize,
            }
        };
        let raw = |i: usize| -> u16 { p.get(i).copied().unwrap_or(0) };
        let lead = intermediates.first().copied();

        match (action, lead) {
            ('h', Some(b'?')) | ('l', Some(b'?')) => {
                for &m in &p {
                    self.set_private_mode(m, action == 'h');
                }
            }
            ('h', None) | ('l', None) => {
                for &m in &p {
                    self.set_ansi_mode(m, action == 'h');
                }
            }
            ('@', None) => self.insert_chars(arg(0, 1)),
            ('A', None) => self.move_up(arg(0, 1)),
            ('B', None) | ('e', None) => self.move_down(arg(0, 1)),
            ('C', None) | ('a', None) => {
                let col = self.cursor.col + arg(0, 1);
                self.goto_col(col);
            }
            ('D', None) => {
                let col = self.cursor.col.saturating_sub(arg(0, 1));
                self.goto_col(col);
            }
            ('E', None) => {
                self.move_down(arg(0, 1));
                self.cursor.col = 0;
            }
            ('F', None) => {
                self.move_up(arg(0, 1));
                self.cursor.col = 0;
            }
            ('G', None) | ('`', None) => self.goto_col(arg(0, 1) - 1),
            ('H', None) | ('f', None) => self.goto(arg(0, 1) - 1, arg(1, 1) - 1),
            ('I', None) => self.tab_forward(arg(0, 1)),
            ('J', None) => self.erase_in_display(raw(0)),
            ('K', None) => self.erase_in_line(raw(0)),
            // DECSED/DECSEL (VT220): selektiv radering.
            ('J', Some(b'?')) => self.selective_erase_in_display(raw(0)),
            ('K', Some(b'?')) => self.erase_in_line_sel(raw(0), true),
            // DECSCA (VT220): 1 = skyddade tecken, 0/2 = oskyddade.
            ('q', Some(b'"')) => self.style.protected = raw(0) == 1,
            ('L', None) => self.insert_lines(arg(0, 1)),
            ('M', None) => self.delete_lines(arg(0, 1)),
            ('P', None) => self.delete_chars(arg(0, 1)),
            ('S', None) => self.scroll_up_region(self.scroll_top, self.scroll_bottom, arg(0, 1)),
            ('T', None) => self.scroll_down_region(self.scroll_top, self.scroll_bottom, arg(0, 1)),
            ('X', None) => self.erase_chars(arg(0, 1)),
            ('Z', None) => self.tab_backward(arg(0, 1)),
            ('b', None) => {
                if let Some(c) = self.last_char {
                    for _ in 0..arg(0, 1).min(65_535) {
                        self.print(c);
                    }
                }
            }
            ('c', None) if raw(0) == 0 => self.responses.extend_from_slice(b"\x1b[?62;22c"),
            ('c', Some(b'>')) if raw(0) == 0 => self.responses.extend_from_slice(b"\x1b[>1;10;0c"),
            ('d', None) => self.goto_row(arg(0, 1) - 1),
            ('g', None) => match raw(0) {
                0 => {
                    let c = self.cursor.col;
                    self.tabs[c] = false;
                }
                3 => self.tabs.iter_mut().for_each(|t| *t = false),
                _ => {}
            },
            ('m', None) => self.sgr(params),
            ('n', None) => match raw(0) {
                5 => self.responses.extend_from_slice(b"\x1b[0n"),
                6 => {
                    let row = if self.modes.origin {
                        self.cursor.row.saturating_sub(self.scroll_top)
                    } else {
                        self.cursor.row
                    };
                    let reply = format!("\x1b[{};{}R", row + 1, self.cursor.col + 1);
                    self.responses.extend_from_slice(reply.as_bytes());
                }
                _ => {}
            },
            ('n', Some(b'?')) if raw(0) == 6 => {
                let reply = format!("\x1b[?{};{}R", self.cursor.row + 1, self.cursor.col + 1);
                self.responses.extend_from_slice(reply.as_bytes());
            }
            ('r', None) => {
                let top = arg(0, 1) - 1;
                let bottom = arg(1, self.rows) - 1;
                if top < bottom && bottom < self.rows {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                    self.goto(0, 0);
                }
            }
            ('s', None) => self.save_cursor(),
            ('u', None) => self.restore_cursor(),
            ('q', Some(b' ')) => {
                self.cursor_shape = match raw(0) {
                    3 | 4 => CursorShape::Underline,
                    5 | 6 => CursorShape::Bar,
                    _ => CursorShape::Block,
                }
            }
            ('p', Some(b'!')) => self.soft_reset(),
            _ => {}
        }
    }

    fn soft_reset(&mut self) {
        self.modes.cursor_visible = true;
        self.modes.insert = false;
        self.modes.origin = false;
        self.modes.autowrap = true;
        self.modes.app_cursor = false;
        self.modes.app_keypad = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.style = Style::default();
        self.charsets = [Charset::Ascii; 2];
        self.active_charset = 0;
        self.saved = [None, None];
        self.cursor.pending_wrap = false;
    }

    fn esc(&mut self, intermediates: &[u8], byte: u8) {
        match (intermediates, byte) {
            ([], b'7') => self.save_cursor(),
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => self.index(),
            ([], b'E') => {
                self.index();
                self.cursor.col = 0;
            }
            ([], b'M') => self.reverse_index(),
            ([], b'H') => {
                let c = self.cursor.col;
                self.tabs[c] = true;
            }
            ([], b'c') => self.reset(),
            ([], b'=') => self.modes.app_keypad = true,
            ([], b'>') => self.modes.app_keypad = false,
            ([b'('], b'0') => self.charsets[0] = Charset::DecSpecial,
            ([b'('], _) => self.charsets[0] = Charset::Ascii,
            ([b')'], b'0') => self.charsets[1] = Charset::DecSpecial,
            ([b')'], _) => self.charsets[1] = Charset::Ascii,
            ([b'#'], b'8') => {
                let cols = self.cols;
                for r in self.grid_mut().iter_mut() {
                    *r = Row {
                        cells: vec![
                            Cell {
                                ch: 'E',
                                ..Cell::default()
                            };
                            cols
                        ],
                        wrapped: false,
                    };
                }
                self.goto(0, 0);
            }
            _ => {}
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.bell = true,
            0x08 => {
                self.cursor.col = self.cursor.col.saturating_sub(1);
                self.cursor.pending_wrap = false;
            }
            0x09 => {
                self.tab_forward(1);
                self.log_char('\t');
            }
            0x0a..=0x0c => {
                self.index();
                if self.modes.linefeed_newline {
                    self.cursor.col = 0;
                }
                self.log_newline();
            }
            0x0d => {
                self.cursor.col = 0;
                self.cursor.pending_wrap = false;
            }
            0x0e => self.active_charset = 1,
            0x0f => self.active_charset = 0,
            _ => {}
        }
    }

    fn osc(&mut self, params: &[&[u8]]) {
        let Some(kind) = params.first() else {
            return;
        };
        match *kind {
            b"0" | b"2" => {
                let parts: Vec<String> = params[1..]
                    .iter()
                    .map(|p| String::from_utf8_lossy(p).into_owned())
                    .collect();
                self.title = parts.join(";");
                self.title_changed = true;
            }
            // Remotish-intern: Wyse/TVI "läs markören" (se `wyse.rs`). Svaret byggs här, där
            // markörens position är känd efter allt som kommit före frågan.
            // Remotish-intern: Wyse 60 nästa/föregående sida (se `wyse.rs`).
            // Nästa/föregående sida går runt: med två sidor visar ESC J och ESC K "the other page".
            crate::wyse::PAGE_OSC => {
                let n = self.page_count.clamp(1, crate::wyse::PAGES);
                let num = || params.get(2).and_then(|p| std::str::from_utf8(p).ok()).and_then(|p| p.parse::<usize>().ok());
                match params.get(1).copied() {
                    Some(b"next") => self.switch_page((self.page + 1) % n),
                    Some(b"prev") => self.switch_page((self.page + n - 1) % n),
                    Some(b"goto") => {
                        if let Some(p) = num() {
                            self.switch_page(p);
                        }
                    }
                    Some(b"define") => {
                        if let Some(c) = num() {
                            self.define_pages(c);
                        }
                    }
                    _ => {}
                }
            }
            crate::wyse::CURSOR_QUERY_OSC => {
                let (row, col) = (self.cursor.row, self.cursor.col);
                match params.get(1).copied() {
                    // ESC ?: rad och kolumn + 0x20 (som ESC =), sedan CR.
                    Some(b"esc") => self.responses.extend_from_slice(&[(row as u8).saturating_add(0x20), (col as u8).saturating_add(0x20), b'\r']),
                    // ESC b (Wyse 60): åtta byte "lllRcccC", decimalt, utan CR (Programmer's Guide
                    // s. 33, "Reading the Cursor's Address").
                    Some(b"dec") => self.responses.extend_from_slice(format!("{:03}R{:03}C", row + 1, col + 1).as_bytes()),
                    // ESC w ` (Wyse 60): sidnumret ('0'–'2'), rad och kolumn + 0x20, sedan CR.
                    Some(b"page") => self.responses.extend_from_slice(&[b'0'.saturating_add(self.page as u8), (row as u8).saturating_add(0x20), (col as u8).saturating_add(0x20), b'\r']),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Absolut position för markören (för t.ex. markering).
    pub fn cursor_point(&self) -> Point {
        Point {
            line: self.scrollback.len() + self.cursor.row,
            col: self.cursor.col,
        }
    }
}

/// Tolkar `5;n` eller `2;r;g;b` (semikolonform). Returnerar färg och antal förbrukade parametrar.
/// SGR som återskapar en cells stil (för [`Terminal::repaint`]).
fn sgr_for(st: &Style) -> String {
    let mut p = vec!["0".to_string()];
    for (on, code) in [(st.bold, "1"), (st.dim, "2"), (st.italic, "3"), (st.underline, "4"), (st.inverse, "7"), (st.hidden, "8"), (st.strikethrough, "9")] {
        if on {
            p.push(code.into());
        }
    }
    for (c, base) in [(st.fg, 38), (st.bg, 48)] {
        match c {
            Color::Default => {}
            Color::Indexed(i) if i < 8 => p.push((base - 8 + i as u32).to_string()),
            Color::Indexed(i) if i < 16 => p.push((base + 52 + i as u32 - 8).to_string()),
            Color::Indexed(i) => p.push(format!("{base};5;{i}")),
            Color::Rgb(r, g, b) => p.push(format!("{base};2;{r};{g};{b}")),
        }
    }
    format!("\x1b[{}m", p.join(";"))
}

fn parse_extended_color_semicolon(rest: &[u16]) -> (Option<Color>, usize) {
    match rest.first() {
        Some(5) => match rest.get(1) {
            Some(&n) => (Some(Color::Indexed(n.min(255) as u8)), 2),
            None => (None, 1),
        },
        Some(2) => {
            if rest.len() >= 4 {
                let c = |v: u16| v.min(255) as u8;
                (Some(Color::Rgb(c(rest[1]), c(rest[2]), c(rest[3]))), 4)
            } else {
                (None, rest.len())
            }
        }
        Some(_) => (None, 1),
        None => (None, 0),
    }
}

/// Tolkar kolonformen `5:n` eller `2:[cs:]r:g:b`.
fn parse_extended_color(sub: &[u16]) -> Option<Color> {
    let c = |v: u16| v.min(255) as u8;
    match sub.first()? {
        5 => sub.get(1).map(|&n| Color::Indexed(c(n))),
        2 => match sub.len() {
            4 => Some(Color::Rgb(c(sub[1]), c(sub[2]), c(sub[3]))),
            n if n >= 5 => Some(Color::Rgb(c(sub[2]), c(sub[3]), c(sub[4]))),
            _ => None,
        },
        _ => None,
    }
}

/// Adapter som kopplar vte-parsern till terminalen utan att exponera `Perform` publikt.
struct Performer<'a>(&'a mut Terminal);

impl Perform for Performer<'_> {
    fn print(&mut self, c: char) {
        self.0.print(c);
    }

    fn execute(&mut self, byte: u8) {
        self.0.execute(byte);
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if !ignore {
            self.0.csi(params, intermediates, action);
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if !ignore {
            self.0.esc(intermediates, byte);
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        self.0.osc(params);
    }
}
