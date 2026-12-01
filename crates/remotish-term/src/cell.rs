//! Celler, färger och textattribut i terminalens rutnät.

/// Färg för förgrund eller bakgrund i en cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Color {
    /// Terminalens standardfärg (förgrund respektive bakgrund).
    #[default]
    Default,
    /// Palettindex 0-255 (0-15 är ANSI-färgerna, 16-231 färgkuben, 232-255 gråskala).
    Indexed(u8),
    /// 24-bitars färg (truecolor).
    Rgb(u8, u8, u8),
}

/// Grafisk stil (SGR) för en cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub hidden: bool,
    pub strikethrough: bool,
    /// Skyddat mot selektiv radering (VT220 DECSCA); visas som vanligt.
    pub protected: bool,
}

impl Style {
    /// Stil för raderade celler: endast bakgrundsfärgen behålls (BCE, som xterm).
    pub fn erased(&self) -> Style {
        Style {
            bg: self.bg,
            ..Style::default()
        }
    }
}

/// En cell i rutnätet.
///
/// Breda tecken (t.ex. CJK) upptar två celler: den första har `width == 2`
/// och den andra är en fortsättningscell med `width == 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cell {
    pub ch: char,
    pub style: Style,
    pub width: u8,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            style: Style::default(),
            width: 1,
        }
    }
}

impl Cell {
    /// Tom cell med given stil.
    pub fn blank(style: Style) -> Cell {
        Cell {
            ch: ' ',
            style,
            width: 1,
        }
    }

    /// Sant om cellen är fortsättningen på ett brett tecken.
    pub fn is_wide_continuation(&self) -> bool {
        self.width == 0
    }

    /// Sant om cellen är ett mellanslag med standardstil.
    pub fn is_empty(&self) -> bool {
        self.ch == ' ' && self.width == 1 && self.style == Style::default()
    }
}

/// En rad i rutnätet eller scrollbufferten.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub(crate) cells: Vec<Cell>,
    /// Sant om raden mjukbröts (autowrap) och fortsätter på nästa rad.
    pub(crate) wrapped: bool,
}

impl Row {
    pub(crate) fn new(cols: usize, style: Style) -> Row {
        Row {
            cells: vec![Cell::blank(style); cols],
            wrapped: false,
        }
    }

    /// Radens celler.
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// Antal celler i raden (rader i scrollbufferten kan ha annan bredd än skärmen).
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.iter().all(Cell::is_empty)
    }

    /// Sant om raden bröts automatiskt och fortsätter på nästa rad.
    pub fn is_wrapped(&self) -> bool {
        self.wrapped
    }

    /// Radens text utan avslutande blanktecken.
    pub fn text(&self) -> String {
        let s: String = self
            .cells
            .iter()
            .filter(|c| !c.is_wide_continuation())
            .map(|c| c.ch)
            .collect();
        s.trim_end_matches(' ').to_string()
    }

    /// Ändrar radens bredd (trunkerar eller fyller ut) och lagar halva breda tecken.
    pub(crate) fn resize(&mut self, cols: usize) {
        self.cells.resize(cols, Cell::default());
        self.fix_wide();
    }

    /// Ersätter föräldralösa halvor av breda tecken med blanktecken.
    pub(crate) fn fix_wide(&mut self) {
        let n = self.cells.len();
        for i in 0..n {
            let c = self.cells[i];
            let orphan_lead = c.width == 2 && (i + 1 >= n || self.cells[i + 1].width != 0);
            let orphan_tail = c.width == 0 && (i == 0 || self.cells[i - 1].width != 2);
            if orphan_lead || orphan_tail {
                self.cells[i] = Cell::blank(c.style);
            }
        }
    }
}
