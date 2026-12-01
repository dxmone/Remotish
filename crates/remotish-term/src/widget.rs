//! egui-widget som ritar en [`Terminal`] och samlar in tangentbords-/musinmatning.
//!
//! ```text
//! let out = TerminalView::new(&mut term).font_size(14.0).show(ui);
//! if !out.input.is_empty() { channel.write(&out.input); }
//! if out.resized { channel.resize(out.size.0, out.size.1); }
//! ```

use egui::text::LayoutJob;
use egui::{
    Color32, CursorIcon, Event, EventFilter, FontId, IdSalt, MouseWheelUnit, PointerButton, Pos2,
    Rect, Response, Sense, Stroke, StrokeKind, TextFormat, Ui, Vec2, pos2, vec2,
};

use crate::cell::{Color, Style};
use crate::keys::{Key, Modifiers, encode_key};
use crate::selection::Point;
use crate::term::{CursorShape, Terminal};

/// Färgpalett för rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    /// ANSI-färgerna 0-15.
    pub ansi: [Color32; 16],
    pub foreground: Color32,
    pub background: Color32,
    pub cursor: Color32,
    /// Textfärg under blockmarkören.
    pub cursor_text: Color32,
    pub selection: Color32,
    /// Fet text i färg 0-7 visas med motsvarande ljusa färg 8-15.
    pub bold_is_bright: bool,
}

impl Default for Palette {
    /// xterm-lik standardpalett med mörk bakgrund.
    fn default() -> Self {
        let c = Color32::from_rgb;
        Palette {
            ansi: [
                c(0, 0, 0),
                c(205, 0, 0),
                c(0, 205, 0),
                c(205, 205, 0),
                c(0, 0, 238),
                c(205, 0, 205),
                c(0, 205, 205),
                c(229, 229, 229),
                c(127, 127, 127),
                c(255, 0, 0),
                c(0, 255, 0),
                c(255, 255, 0),
                c(92, 92, 255),
                c(255, 0, 255),
                c(0, 255, 255),
                c(255, 255, 255),
            ],
            foreground: c(229, 229, 229),
            background: c(0, 0, 0),
            cursor: c(229, 229, 229),
            cursor_text: c(0, 0, 0),
            selection: c(70, 90, 140),
            bold_is_bright: true,
        }
    }
}

impl Palette {
    /// Färg för palettindex 0-255 (16 ANSI + 6x6x6-kub + 24 gråtoner).
    pub fn indexed(&self, i: u8) -> Color32 {
        match i {
            0..=15 => self.ansi[i as usize],
            16..=231 => {
                let i = i - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                Color32::from_rgb(level(i / 36), level((i / 6) % 6), level(i % 6))
            }
            _ => {
                let v = 8 + 10 * (i - 232);
                Color32::from_rgb(v, v, v)
            }
        }
    }

    /// Löser upp (förgrund, bakgrund) för en stil, inklusive fet-som-ljus, dim och inverterat.
    pub fn resolve(&self, style: &Style) -> (Color32, Color32) {
        let mut fg = match style.fg {
            Color::Default => self.foreground,
            Color::Indexed(i) if style.bold && self.bold_is_bright && i < 8 => self.indexed(i + 8),
            Color::Indexed(i) => self.indexed(i),
            Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        };
        let mut bg = match style.bg {
            Color::Default => self.background,
            Color::Indexed(i) => self.indexed(i),
            Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        };
        if style.dim {
            fg = Color32::from_rgb(
                (fg.r() as u16 * 2 / 3) as u8,
                (fg.g() as u16 * 2 / 3) as u8,
                (fg.b() as u16 * 2 / 3) as u8,
            );
        }
        if style.inverse {
            std::mem::swap(&mut fg, &mut bg);
        }
        if style.hidden {
            fg = bg;
        }
        (fg, bg)
    }
}

/// Resultat från [`TerminalView::show`].
pub struct TerminalOutput {
    pub response: Response,
    /// Bytes som ska skickas till fjärrsidan (tangenter, text, inklistring).
    pub input: Vec<u8>,
    /// Storlek (kolumner, rader) som får plats i det tillgängliga utrymmet.
    pub size: (u16, u16),
    /// Sant om storleken ändrats sedan förra bildrutan (terminalen har då redan
    /// ändrats om `auto_resize` är på); anroparen bör meddela PTY/kanal.
    pub resized: bool,
    /// Text som kopierats till urklipp denna bildruta.
    pub copied: Option<String>,
}

/// Widget som visar en terminal.
pub struct TerminalView<'a> {
    term: &'a mut Terminal,
    font_size: f32,
    palette: Option<&'a Palette>,
    id_salt: IdSalt,
    padding: f32,
    auto_resize: bool,
    copy_on_select: bool,
}

#[derive(Clone, Copy, Default)]
struct ViewState {
    size: (u16, u16),
    wheel_acc: f32,
    anchor: Option<Point>,
}

impl<'a> TerminalView<'a> {
    pub fn new(term: &'a mut Terminal) -> Self {
        TerminalView {
            term,
            font_size: 14.0,
            palette: None,
            id_salt: IdSalt::new("remotish_terminal_view"),
            padding: 2.0,
            auto_resize: true,
            copy_on_select: false,
        }
    }

    pub fn font_size(mut self, size: f32) -> Self {
        self.font_size = size;
        self
    }

    pub fn palette(mut self, palette: &'a Palette) -> Self {
        self.palette = Some(palette);
        self
    }

    /// Unikt id-salt när flera terminaler visas samtidigt (t.ex. flikar).
    pub fn id_salt(mut self, salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        self.id_salt = IdSalt::new(("remotish_terminal_view", salt));
        self
    }

    pub fn padding(mut self, padding: f32) -> Self {
        self.padding = padding;
        self
    }

    /// Ändra terminalens storlek automatiskt efter tillgängligt utrymme (standard: på).
    pub fn auto_resize(mut self, on: bool) -> Self {
        self.auto_resize = on;
        self
    }

    /// Kopiera automatiskt till urklipp när en markering avslutas.
    pub fn copy_on_select(mut self, on: bool) -> Self {
        self.copy_on_select = on;
        self
    }

    pub fn show(self, ui: &mut Ui) -> TerminalOutput {
        let default_palette = Palette::default();
        let palette = self.palette.unwrap_or(&default_palette);
        let term = self.term;
        let font_id = FontId::monospace(self.font_size);
        let (cw, rh) = ui
            .ctx()
            .fonts_mut(|f| (f.glyph_width(&font_id, 'M'), f.row_height(&font_id)));
        let cw = cw.max(1.0);
        let rh = rh.max(1.0);

        // Storlek.
        let avail = ui.available_size().max(vec2(cw, rh));
        let cols = (((avail.x - 2.0 * self.padding) / cw).floor() as i64).clamp(1, 1000) as u16;
        let rows = (((avail.y - 2.0 * self.padding) / rh).floor() as i64).clamp(1, 1000) as u16;
        let (rect, _) = ui.allocate_exact_size(avail, Sense::hover());
        let id = ui.scope_id().with_salt(self.id_salt);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let state_id = id.with("state");
        let mut state: ViewState = ui.ctx().data(|d| d.get_temp(state_id)).unwrap_or_default();
        let resized = state.size != (cols, rows);
        state.size = (cols, rows);
        if self.auto_resize && (term.cols() != cols as usize || term.rows() != rows as usize) {
            term.resize(cols, rows);
        }

        let origin = rect.min + vec2(self.padding, self.padding);
        let point_at = |term: &Terminal, pos: Pos2| -> Point {
            let col = ((pos.x - origin.x) / cw)
                .floor()
                .clamp(0.0, term.cols() as f32 - 1.0);
            let row = ((pos.y - origin.y) / rh)
                .floor()
                .clamp(0.0, term.rows() as f32 - 1.0);
            Point::new(term.first_visible_line() + row as usize, col as usize)
        };

        let mut input = Vec::new();
        let mut copied = None;

        // Fokus och mus.
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        if response.double_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                term.select_word(point_at(term, pos));
            }
        } else if response.clicked_by(PointerButton::Primary) {
            term.clear_selection();
        }
        if response.drag_started_by(PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let p = point_at(term, pos);
            state.anchor = Some(p);
            term.set_selection(p, p);
        }
        if response.dragged_by(PointerButton::Primary)
            && let (Some(anchor), Some(pos)) = (state.anchor, response.interact_pointer_pos())
        {
            // Automatisk scrollning när man drar utanför ytan.
            if pos.y < rect.top() {
                term.scroll_display(1);
            } else if pos.y > rect.bottom() {
                term.scroll_display(-1);
            }
            term.set_selection(anchor, point_at(term, pos));
        }
        if response.drag_stopped() {
            state.anchor = None;
            if self.copy_on_select
                && let Some(text) = term.selection_text()
                && !text.is_empty()
            {
                ui.ctx().copy_text(text.clone());
                copied = Some(text);
            }
        }

        // Mushjul.
        if response.hovered() {
            let events = ui.input(|i| i.events.clone());
            for ev in &events {
                if let Event::MouseWheel { unit, delta, .. } = ev {
                    let lines = match unit {
                        MouseWheelUnit::Line => delta.y * 3.0,
                        MouseWheelUnit::Point => delta.y / rh,
                        MouseWheelUnit::Page => delta.y * rows as f32,
                    };
                    state.wheel_acc += lines;
                }
            }
            let whole = state.wheel_acc.trunc();
            state.wheel_acc -= whole;
            let n = whole as isize;
            if n != 0 {
                if term.alt_screen_active() {
                    // Alternativ scrollning: skicka piltangenter till helskärmsprogram.
                    let key = if n > 0 { Key::Up } else { Key::Down };
                    for _ in 0..n.unsigned_abs() {
                        if let Some(b) = encode_key(key, Modifiers::NONE, term.app_cursor()) {
                            input.extend_from_slice(&b);
                        }
                    }
                } else {
                    term.scroll_display(n);
                }
            }
        }

        // Tangentbord.
        if response.has_focus() {
            ui.ctx().memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
            let (events, mods, insert_down, delete_down) = ui.input(|i| {
                (
                    i.events.clone(),
                    i.modifiers,
                    i.key_down(egui::Key::Insert),
                    i.key_down(egui::Key::Delete),
                )
            });
            let before = input.len();
            for ev in &events {
                match ev {
                    Event::Text(text) => {
                        // Alt+tecken hanteras via Key-händelsen (ESC-prefix).
                        if !(mods.alt && !mods.ctrl) {
                            input.extend_from_slice(text.as_bytes());
                        }
                    }
                    Event::Ime(egui::ImeEvent::Commit(text)) => {
                        input.extend_from_slice(text.as_bytes());
                    }
                    Event::Paste(text) => paste(&mut input, text, term.bracketed_paste()),
                    Event::Copy => {
                        // Ctrl+Insert kopierar, Ctrl+C skickar ^C.
                        if insert_down || mods.shift {
                            if let Some(text) = term.selection_text() {
                                ui.ctx().copy_text(text.clone());
                                copied = Some(text);
                            }
                        } else {
                            input.push(0x03);
                        }
                    }
                    Event::Cut => {
                        if delete_down {
                            let m = Modifiers::SHIFT;
                            input.extend(encode_key(Key::Delete, m, false).unwrap_or_default());
                        } else {
                            input.push(0x18);
                        }
                    }
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        let m = Modifiers {
                            shift: modifiers.shift,
                            ctrl: modifiers.ctrl,
                            alt: modifiers.alt,
                        };
                        // Ctrl+Shift+C kopierar markeringen.
                        if m.ctrl && m.shift && !m.alt && *key == egui::Key::C {
                            if let Some(text) = term.selection_text() {
                                ui.ctx().copy_text(text.clone());
                                copied = Some(text);
                            }
                            continue;
                        }
                        // Shift+PgUp/PgDn scrollar lokalt i historiken.
                        if m.shift && !m.ctrl && !m.alt {
                            match key {
                                egui::Key::PageUp => {
                                    term.scroll_display(rows as isize - 1);
                                    continue;
                                }
                                egui::Key::PageDown => {
                                    term.scroll_display(-(rows as isize - 1));
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        if let Some(k) = map_key(*key, m)
                            && let Some(bytes) = encode_key(k, m, term.app_cursor())
                        {
                            input.extend_from_slice(&bytes);
                        }
                    }
                    _ => {}
                }
            }
            if input.len() > before {
                term.scroll_to_bottom();
                term.clear_selection();
            }
        }

        // Rendering.
        if ui.is_rect_visible(rect) {
            paint(
                ui,
                term,
                palette,
                &font_id,
                rect,
                origin,
                cw,
                rh,
                response.has_focus(),
            );
        }

        ui.ctx().data_mut(|d| d.insert_temp(state_id, state));
        TerminalOutput {
            response,
            input,
            size: (cols, rows),
            resized,
            copied,
        }
    }
}

/// Lägger till inklistrad text; radslut normaliseras till CR och bracketed paste används vid behov.
fn paste(out: &mut Vec<u8>, text: &str, bracketed: bool) {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // Ta bort eventuella avslutningssekvenser i texten så att den inte kan bryta sig ut.
        let text = text.replace("\x1b[201~", "");
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
    } else {
        out.extend_from_slice(text.as_bytes());
    }
}

/// Översätter en egui-tangent till kärnans [`Key`]. Teckentangenter returneras bara
/// tillsammans med Ctrl eller Alt (annars kommer de som `Event::Text`).
fn map_key(key: egui::Key, m: Modifiers) -> Option<Key> {
    use egui::Key as E;
    Some(match key {
        E::ArrowUp => Key::Up,
        E::ArrowDown => Key::Down,
        E::ArrowLeft => Key::Left,
        E::ArrowRight => Key::Right,
        E::Home => Key::Home,
        E::End => Key::End,
        E::PageUp => Key::PageUp,
        E::PageDown => Key::PageDown,
        E::Insert => Key::Insert,
        E::Delete => Key::Delete,
        E::Enter => Key::Enter,
        E::Backspace => Key::Backspace,
        E::Tab => Key::Tab,
        E::Escape => Key::Escape,
        E::F1 => Key::F(1),
        E::F2 => Key::F(2),
        E::F3 => Key::F(3),
        E::F4 => Key::F(4),
        E::F5 => Key::F(5),
        E::F6 => Key::F(6),
        E::F7 => Key::F(7),
        E::F8 => Key::F(8),
        E::F9 => Key::F(9),
        E::F10 => Key::F(10),
        E::F11 => Key::F(11),
        E::F12 => Key::F(12),
        _ => {
            // Ctrl+Alt behandlas som AltGr: texten kommer som Event::Text.
            if m.ctrl == m.alt {
                return None;
            }
            if key == E::Space {
                return Some(Key::Char(' '));
            }
            let mut chars = key.symbol_or_name().chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            let c = if m.shift {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            };
            Key::Char(c)
        }
    })
}

/// Rektangel för kolumnerna `start..end` på raden med överkant `y`.
fn cell_rect(origin: Pos2, start: usize, end: usize, y: f32, cw: f32, rh: f32) -> Rect {
    Rect::from_min_max(
        pos2(origin.x + start as f32 * cw, y),
        pos2(origin.x + end as f32 * cw, y + rh),
    )
}

/// Hjälpfunktion: stil och färger för en cell med hänsyn till markering och markör.
#[derive(Clone, Copy, PartialEq)]
struct RunStyle {
    fg: Color32,
    bg: Color32,
    italic: bool,
    underline: bool,
    strike: bool,
}

#[allow(clippy::too_many_arguments)]
fn paint(
    ui: &Ui,
    term: &Terminal,
    palette: &Palette,
    font_id: &FontId,
    rect: Rect,
    origin: Pos2,
    cw: f32,
    rh: f32,
    focused: bool,
) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, palette.background);

    let selection = term.selection();
    let first = term.first_visible_line();
    let cursor_visible = term.cursor_visible() && term.display_offset() == 0;
    let block_cursor = cursor_visible && focused && term.cursor_shape() == CursorShape::Block;
    let cols = term.cols();

    // Bakgrundsrutor och textkörningar samlas först (inom ett enda lås av
    // typsnittssystemet) och ritas sedan i rätt ordning.
    let mut bg_rects: Vec<(Rect, Color32)> = Vec::new();
    let mut galleys = Vec::new();

    ui.ctx().fonts_mut(|f| {
        let mut jobs: Vec<(Pos2, LayoutJob)> = Vec::new();
        let mut emit = |job: Option<(Pos2, LayoutJob)>| {
            if let Some((pos, j)) = job {
                let visible = j.sections.iter().any(|s| {
                    s.format.underline != Stroke::NONE || s.format.strikethrough != Stroke::NONE
                }) || !j.text.trim().is_empty();
                if visible {
                    jobs.push((pos, j));
                }
            }
        };
        for r in 0..term.rows() {
            let line = first + r;
            let Some(row) = term.line(line) else {
                continue;
            };
            let y = origin.y + r as f32 * rh;
            let cells = row.cells();
            let n = cells.len().min(cols);
            let mut c = 0;
            // Pågående textkörning och bakgrundskörning.
            let mut job: Option<(Pos2, LayoutJob)> = None;
            let mut cur: Option<RunStyle> = None;
            let mut text = String::new();
            let mut bg_run: Option<(usize, usize, Color32)> = None;

            let flush =
                |job: &mut Option<(Pos2, LayoutJob)>, text: &mut String, cur: &Option<RunStyle>| {
                    if let (Some((_, j)), Some(s)) = (job.as_mut(), cur)
                        && !text.is_empty()
                    {
                        let line_stroke = |on: bool| {
                            if on {
                                Stroke::new(1.0, s.fg)
                            } else {
                                Stroke::NONE
                            }
                        };
                        j.append(
                            text,
                            0.0,
                            TextFormat {
                                font_id: font_id.clone(),
                                color: s.fg,
                                italics: s.italic,
                                underline: line_stroke(s.underline),
                                strikethrough: line_stroke(s.strike),
                                ..Default::default()
                            },
                        );
                    }
                    text.clear();
                };

            while c < n {
                let cell = &cells[c];
                if cell.is_wide_continuation() {
                    c += 1;
                    continue;
                }
                let w = (cell.width as usize).max(1);
                let selected = selection.is_some_and(|s| s.contains(line, c));
                let is_cursor =
                    block_cursor && line == first + term.cursor_row() && c == term.cursor_col();
                let (mut fg, mut bg) = palette.resolve(&cell.style);
                if selected {
                    bg = palette.selection;
                }
                if is_cursor {
                    fg = palette.cursor_text;
                    bg = palette.cursor;
                }
                // Bakgrund: slå ihop intilliggande celler med samma färg.
                match bg_run {
                    Some((_, ref mut end, color)) if color == bg && *end == c => *end = c + w,
                    _ => {
                        if let Some((s, e, color)) = bg_run.take()
                            && color != palette.background
                        {
                            bg_rects.push((cell_rect(origin, s, e, y, cw, rh), color));
                        }
                        bg_run = Some((c, c + w, bg));
                    }
                }
                let rs = RunStyle {
                    fg,
                    bg,
                    italic: cell.style.italic,
                    underline: cell.style.underline,
                    strike: cell.style.strikethrough,
                };
                // Breda tecken, och tecken vars glyf inte är exakt en cell bred
                // (t.ex. från reservtypsnitt), ritas i egen körning på exakt kolumnposition.
                let isolated = w != 1
                    || (!cell.ch.is_ascii() && (f.glyph_width(font_id, cell.ch) - cw).abs() > 0.01);
                let x = origin.x + c as f32 * cw;
                if isolated || job.is_none() {
                    flush(&mut job, &mut text, &cur);
                    emit(job.take());
                    job = Some((pos2(x, y), LayoutJob::default()));
                    cur = Some(rs);
                } else if cur != Some(rs) {
                    flush(&mut job, &mut text, &cur);
                    cur = Some(rs);
                }
                text.push(cell.ch);
                if isolated {
                    flush(&mut job, &mut text, &cur);
                    emit(job.take());
                    cur = None;
                }
                c += w;
            }
            flush(&mut job, &mut text, &cur);
            emit(job.take());
            if let Some((s, e, color)) = bg_run
                && color != palette.background
            {
                bg_rects.push((cell_rect(origin, s, e, y, cw, rh), color));
            }
        }
        galleys = jobs
            .into_iter()
            .map(|(pos, j)| (pos, f.layout_job(j)))
            .collect();
    });

    for (r, color) in bg_rects {
        painter.rect_filled(r, 0.0, color);
    }
    for (pos, galley) in galleys {
        painter.galley(pos, galley, palette.foreground);
    }

    // Markör som inte är fyllt block.
    if cursor_visible && !block_cursor {
        let x = origin.x + term.cursor_col() as f32 * cw;
        let y = origin.y + term.cursor_row() as f32 * rh;
        let cell = Rect::from_min_size(pos2(x, y), vec2(cw, rh));
        if !focused {
            painter.rect_stroke(
                cell.shrink(0.5),
                0.0,
                Stroke::new(1.0, palette.cursor),
                StrokeKind::Inside,
            );
        } else {
            let r = match term.cursor_shape() {
                CursorShape::Underline => {
                    Rect::from_min_max(pos2(cell.left(), cell.bottom() - 2.0), cell.max)
                }
                _ => Rect::from_min_size(cell.min, Vec2::new(2.0, rh)),
            };
            painter.rect_filled(r, 0.0, palette.cursor);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, RawInput};

    struct Harness {
        ctx: Context,
        term: Terminal,
        time: f64,
    }

    impl Harness {
        fn new() -> Self {
            Harness {
                ctx: Context::default(),
                term: Terminal::new(80, 24),
                time: 0.0,
            }
        }

        /// Kör en bildruta med givna händelser och returnerar (input, size, resized).
        fn frame(&mut self, events: Vec<Event>) -> (Vec<u8>, (u16, u16), bool) {
            self.time += 0.1;
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut result = (Vec::new(), (0, 0), false);
            let term = &mut self.term;
            let mut output = self.ctx.run_ui(raw, |ui| {
                let out = TerminalView::new(term).show(ui);
                result.0.extend(out.input);
                result.1 = out.size;
                result.2 |= out.resized;
            });
            output.textures_delta.clear();
            result
        }

        fn click(&mut self, pos: Pos2) {
            let m = egui::Modifiers::NONE;
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: m,
            }]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: m,
            }]);
        }
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn computes_size_and_resizes_terminal() {
        let mut h = Harness::new();
        let (_, size, resized) = h.frame(vec![]);
        assert!(size.0 > 10 && size.1 > 5, "storlek {size:?}");
        assert!(resized);
        assert_eq!(
            (h.term.cols(), h.term.rows()),
            (size.0 as usize, size.1 as usize)
        );
        let (_, size2, resized2) = h.frame(vec![]);
        assert_eq!(size, size2);
        assert!(!resized2);
    }

    #[test]
    fn keyboard_input_after_focus() {
        let mut h = Harness::new();
        h.term.feed("hej\r\n\x1b[31mröd\x1b[0m 漢字".as_bytes());
        h.frame(vec![]);
        // Utan fokus skickas inget.
        let (input, ..) = h.frame(vec![Event::Text("x".into())]);
        assert!(input.is_empty());
        h.click(pos2(100.0, 100.0));
        let ctrl = egui::Modifiers::CTRL;
        let (input, ..) = h.frame(vec![
            Event::Text("ls".into()),
            key(egui::Key::Enter, egui::Modifiers::NONE),
            key(egui::Key::ArrowUp, egui::Modifiers::NONE),
            key(egui::Key::D, ctrl),
            Event::Copy,
        ]);
        assert_eq!(input, b"ls\r\x1b[A\x04\x03");
    }

    #[test]
    fn paste_uses_bracketed_mode() {
        let mut h = Harness::new();
        h.frame(vec![]);
        h.click(pos2(50.0, 50.0));
        let (input, ..) = h.frame(vec![Event::Paste("a\nb".into())]);
        assert_eq!(input, b"a\rb");
        h.term.feed(b"\x1b[?2004h");
        let (input, ..) = h.frame(vec![Event::Paste("x\r\ny".into())]);
        assert_eq!(input, b"\x1b[200~x\ry\x1b[201~");
    }

    #[test]
    fn mouse_wheel_scrolls_scrollback() {
        let mut h = Harness::new();
        h.frame(vec![]);
        for i in 0..100 {
            h.term.feed(format!("line {i}\r\n").as_bytes());
        }
        h.frame(vec![Event::PointerMoved(pos2(100.0, 100.0))]);
        h.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 2.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(h.term.display_offset(), 6);
    }

    #[test]
    fn palette_colors() {
        let p = Palette::default();
        assert_eq!(p.indexed(1), Color32::from_rgb(205, 0, 0));
        assert_eq!(p.indexed(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(p.indexed(196), Color32::from_rgb(255, 0, 0));
        assert_eq!(p.indexed(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(p.indexed(232), Color32::from_rgb(8, 8, 8));
        assert_eq!(p.indexed(255), Color32::from_rgb(238, 238, 238));
        let bold_red = Style {
            fg: Color::Indexed(1),
            bold: true,
            ..Style::default()
        };
        assert_eq!(p.resolve(&bold_red).0, p.indexed(9));
        let inv = Style {
            fg: Color::Rgb(1, 2, 3),
            inverse: true,
            ..Style::default()
        };
        assert_eq!(p.resolve(&inv), (p.background, Color32::from_rgb(1, 2, 3)));
    }

    #[test]
    fn map_key_handles_altgr_and_ctrl() {
        let ctrl = Modifiers::CTRL;
        assert_eq!(map_key(egui::Key::C, ctrl), Some(Key::Char('c')));
        assert_eq!(map_key(egui::Key::OpenBracket, ctrl), Some(Key::Char('[')));
        assert_eq!(map_key(egui::Key::Space, ctrl), Some(Key::Char(' ')));
        let altgr = Modifiers {
            ctrl: true,
            alt: true,
            shift: false,
        };
        assert_eq!(map_key(egui::Key::Num2, altgr), None);
        assert_eq!(map_key(egui::Key::A, Modifiers::NONE), None);
        assert_eq!(map_key(egui::Key::F5, Modifiers::NONE), Some(Key::F(5)));
    }
}
