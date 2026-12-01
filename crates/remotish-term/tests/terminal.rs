//! Tester av terminalens tolkning av text och escape-sekvenser.

use remotish_term::{Color, CursorShape, Terminal};

fn term(cols: u16, rows: u16) -> Terminal {
    Terminal::new(cols, rows)
}

fn feed(t: &mut Terminal, s: &str) {
    t.feed(s.as_bytes());
}

fn cursor(t: &Terminal) -> (usize, usize) {
    (t.cursor_row(), t.cursor_col())
}

/// Fyller skärmen med raderna "r0", "r1", ...
fn fill_rows(t: &mut Terminal) {
    let rows = t.rows();
    for i in 0..rows {
        feed(t, &format!("\x1b[{};1Hr{}", i + 1, i));
    }
}

// ---------------------------------------------------------------------------
// Text, radbrytning, CR/LF
// ---------------------------------------------------------------------------

#[test]
fn plain_text() {
    let mut t = term(20, 5);
    feed(&mut t, "hello");
    assert_eq!(t.row_text(0), "hello");
    assert_eq!(cursor(&t), (0, 5));
}

#[test]
fn autowrap_wraps_to_next_line() {
    let mut t = term(10, 3);
    feed(&mut t, "0123456789AB");
    assert_eq!(t.row_text(0), "0123456789");
    assert_eq!(t.row_text(1), "AB");
    assert!(t.screen_row(0).is_wrapped());
    assert!(!t.screen_row(1).is_wrapped());
    assert_eq!(cursor(&t), (1, 2));
}

#[test]
fn pending_wrap_semantics() {
    let mut t = term(10, 3);
    feed(&mut t, "0123456789");
    // Markören står kvar i sista kolumnen med väntande radbrytning.
    assert_eq!(cursor(&t), (0, 9));
    assert!(t.pending_wrap());
    assert_eq!(t.row_text(1), "");
    // CRLF direkt efter full rad ger ingen tom rad.
    feed(&mut t, "\r\nX");
    assert_eq!(t.row_text(1), "X");
    assert!(!t.screen_row(0).is_wrapped());
    // Markörförflyttning nollställer väntande radbrytning.
    feed(&mut t, "\x1b[3;1H0123456789\x1b[3;10HZ");
    assert_eq!(t.row_text(2), "012345678Z");
}

#[test]
fn autowrap_disabled_overwrites_last_column() {
    let mut t = term(10, 3);
    feed(&mut t, "\x1b[?7l0123456789AB");
    assert!(!t.autowrap());
    assert_eq!(t.row_text(0), "012345678B");
    assert_eq!(t.row_text(1), "");
    feed(&mut t, "\x1b[?7h");
    assert!(t.autowrap());
}

#[test]
fn cr_and_lf() {
    let mut t = term(10, 4);
    feed(&mut t, "ab\ncd\r\nef");
    assert_eq!(t.row_text(0), "ab");
    assert_eq!(t.row_text(1), "  cd");
    assert_eq!(t.row_text(2), "ef");
    feed(&mut t, "\rX");
    assert_eq!(t.row_text(2), "Xf");
}

#[test]
fn backspace_and_tab() {
    let mut t = term(30, 2);
    feed(&mut t, "abc\x08\x08X");
    assert_eq!(t.row_text(0), "aXc");
    feed(&mut t, "\r\na\tb\tc");
    assert_eq!(t.row_text(1), "a       b       c");
    // Tab vid slutet stannar i sista kolumnen.
    feed(&mut t, "\t\t\t\t");
    assert_eq!(t.cursor_col(), 29);
}

#[test]
fn tab_stops_set_clear_and_backtab() {
    let mut t = term(40, 2);
    feed(&mut t, "\x1b[3g"); // rensa alla
    feed(&mut t, "\x1b[5G\x1bH\x1b[1G\t");
    assert_eq!(t.cursor_col(), 4);
    feed(&mut t, "\t");
    assert_eq!(t.cursor_col(), 39);
    feed(&mut t, "\x1b[Z");
    assert_eq!(t.cursor_col(), 4);
    feed(&mut t, "\x1b[g\x1b[1G\t");
    assert_eq!(t.cursor_col(), 39);
}

#[test]
fn split_sequences_across_feeds() {
    let mut t = term(10, 2);
    t.feed(b"\x1b[3");
    t.feed(b"1mR\xc3");
    t.feed(b"\xa5");
    assert_eq!(t.row_text(0), "Rå");
    assert_eq!(t.cell(0, 0).style.fg, Color::Indexed(1));
}

#[test]
fn repeat_last_char() {
    let mut t = term(10, 2);
    feed(&mut t, "a\x1b[3b");
    assert_eq!(t.row_text(0), "aaaa");
}

#[test]
fn insert_mode() {
    let mut t = term(10, 2);
    feed(&mut t, "abcd\x1b[1;2H\x1b[4hXY\x1b[4l");
    assert_eq!(t.row_text(0), "aXYbcd");
    feed(&mut t, "Z");
    assert_eq!(t.row_text(0), "aXYZcd");
}

// ---------------------------------------------------------------------------
// Markörförflyttning
// ---------------------------------------------------------------------------

#[test]
fn cup_positions_and_clamps() {
    let mut t = term(20, 10);
    feed(&mut t, "\x1b[5;10H");
    assert_eq!(cursor(&t), (4, 9));
    feed(&mut t, "\x1b[H");
    assert_eq!(cursor(&t), (0, 0));
    feed(&mut t, "\x1b[99;99H");
    assert_eq!(cursor(&t), (9, 19));
    feed(&mut t, "\x1b[3;4f");
    assert_eq!(cursor(&t), (2, 3));
    feed(&mut t, "\x1b[;7H");
    assert_eq!(cursor(&t), (0, 6));
}

#[test]
fn relative_cursor_movement() {
    let mut t = term(20, 10);
    feed(&mut t, "\x1b[5;5H\x1b[2A");
    assert_eq!(cursor(&t), (2, 4));
    feed(&mut t, "\x1b[3B");
    assert_eq!(cursor(&t), (5, 4));
    feed(&mut t, "\x1b[4C");
    assert_eq!(cursor(&t), (5, 8));
    feed(&mut t, "\x1b[2D");
    assert_eq!(cursor(&t), (5, 6));
    feed(&mut t, "\x1b[A"); // standard 1
    assert_eq!(cursor(&t), (4, 6));
    feed(&mut t, "\x1b[0B"); // 0 betyder 1
    assert_eq!(cursor(&t), (5, 6));
    feed(&mut t, "\x1b[99A");
    assert_eq!(cursor(&t), (0, 6));
    feed(&mut t, "\x1b[99B");
    assert_eq!(cursor(&t), (9, 6));
    feed(&mut t, "\x1b[99C");
    assert_eq!(cursor(&t), (9, 19));
    feed(&mut t, "\x1b[99D");
    assert_eq!(cursor(&t), (9, 0));
}

#[test]
fn cha_vpa_cnl_cpl() {
    let mut t = term(20, 10);
    feed(&mut t, "\x1b[4;4H\x1b[10G");
    assert_eq!(cursor(&t), (3, 9));
    feed(&mut t, "\x1b[7d");
    assert_eq!(cursor(&t), (6, 9));
    feed(&mut t, "\x1b[2E");
    assert_eq!(cursor(&t), (8, 0));
    feed(&mut t, "\x1b[5;5H\x1b[3F");
    assert_eq!(cursor(&t), (1, 0));
}

#[test]
fn save_and_restore_cursor_with_attributes() {
    let mut t = term(20, 5);
    feed(&mut t, "\x1b[3;4H\x1b[1;32m\x1b7\x1b[H\x1b[0mA\x1b8B");
    assert_eq!(t.cell(0, 0).style.fg, Color::Default);
    let b = t.cell(2, 3);
    assert_eq!(b.ch, 'B');
    assert!(b.style.bold);
    assert_eq!(b.style.fg, Color::Indexed(2));
    // CSI s / CSI u
    feed(&mut t, "\x1b[0m\x1b[2;2H\x1b[s\x1b[5;5H\x1b[u");
    assert_eq!(cursor(&t), (1, 1));
}

// ---------------------------------------------------------------------------
// Radering
// ---------------------------------------------------------------------------

#[test]
fn erase_in_display_variants() {
    let mut t = term(5, 4);
    let fill = |t: &mut Terminal| feed(t, "\x1b[H11111222223333344444\x1b[3;3H");
    fill(&mut t);
    feed(&mut t, "\x1b[J");
    assert_eq!(t.screen_text(), "11111\n22222\n33\n");

    let mut t = term(5, 4);
    fill(&mut t);
    feed(&mut t, "\x1b[1J");
    assert_eq!(t.screen_text(), "\n\n   33\n44444");

    let mut t = term(5, 4);
    fill(&mut t);
    feed(&mut t, "\x1b[2J");
    assert_eq!(t.screen_text(), "\n\n\n");
    // ED påverkar inte markören.
    assert_eq!(cursor(&t), (2, 2));
}

#[test]
fn erase_scrollback_ed3() {
    let mut t = term(5, 2);
    feed(&mut t, "a\r\nb\r\nc\r\nd");
    assert_eq!(t.scrollback_len(), 2);
    feed(&mut t, "\x1b[3J");
    assert_eq!(t.scrollback_len(), 0);
    assert_eq!(t.screen_text(), "c\nd");
}

#[test]
fn erase_in_line_variants() {
    let mut t = term(10, 1);
    feed(&mut t, "0123456789\x1b[1;5H\x1b[K");
    assert_eq!(t.row_text(0), "0123");
    feed(&mut t, "\x1b[1;1H0123456789\x1b[1;5H\x1b[1K");
    assert_eq!(t.row_text(0), "     56789");
    feed(&mut t, "\x1b[2K");
    assert_eq!(t.row_text(0), "");
}

#[test]
fn erase_uses_background_color() {
    let mut t = term(10, 2);
    feed(&mut t, "\x1b[44m\x1b[2K\x1b[0m");
    for c in t.screen_row(0).cells() {
        assert_eq!(c.style.bg, Color::Indexed(4));
        assert!(!c.style.bold);
    }
    assert_eq!(t.cell(1, 0).style.bg, Color::Default);
}

#[test]
fn insert_delete_erase_chars() {
    let mut t = term(10, 1);
    feed(&mut t, "abcdefgh\x1b[1;3H\x1b[2@");
    assert_eq!(t.row_text(0), "ab  cdefgh");
    feed(&mut t, "\x1b[3P");
    assert_eq!(t.row_text(0), "abdefgh");
    feed(&mut t, "\x1b[2X");
    assert_eq!(t.row_text(0), "ab  fgh");
    assert_eq!(cursor(&t), (0, 2));
}

// ---------------------------------------------------------------------------
// SGR
// ---------------------------------------------------------------------------

#[test]
fn sgr_basic_attributes() {
    let mut t = term(20, 1);
    feed(&mut t, "\x1b[1;3;4;7;31;42mX\x1b[0mY\x1b[2mZ");
    let x = t.cell(0, 0).style;
    assert!(x.bold && x.italic && x.underline && x.inverse);
    assert_eq!(x.fg, Color::Indexed(1));
    assert_eq!(x.bg, Color::Indexed(2));
    assert_eq!(t.cell(0, 1).style, Default::default());
    assert!(t.cell(0, 2).style.dim);
}

#[test]
fn sgr_reset_individual_attributes() {
    let mut t = term(20, 1);
    feed(&mut t, "\x1b[1;3;4;7;33;44m\x1b[22;23;24;27;39;49mX");
    assert_eq!(t.cell(0, 0).style, Default::default());
    feed(&mut t, "\x1b[mY");
    assert_eq!(t.cell(0, 1).style, Default::default());
}

#[test]
fn sgr_bright_colors() {
    let mut t = term(20, 1);
    feed(&mut t, "\x1b[91;102mX");
    assert_eq!(t.cell(0, 0).style.fg, Color::Indexed(9));
    assert_eq!(t.cell(0, 0).style.bg, Color::Indexed(10));
}

#[test]
fn sgr_256_colors() {
    let mut t = term(20, 1);
    feed(&mut t, "\x1b[38;5;196;48;5;21mZ\x1b[38:5:46mW");
    assert_eq!(t.cell(0, 0).style.fg, Color::Indexed(196));
    assert_eq!(t.cell(0, 0).style.bg, Color::Indexed(21));
    assert_eq!(t.cell(0, 1).style.fg, Color::Indexed(46));
    assert_eq!(t.cell(0, 1).style.bg, Color::Indexed(21));
}

#[test]
fn sgr_truecolor() {
    let mut t = term(20, 1);
    feed(
        &mut t,
        "\x1b[38;2;10;20;30;1mA\x1b[48:2::40:50:60mB\x1b[38:2:7:8:9mC",
    );
    let a = t.cell(0, 0).style;
    assert_eq!(a.fg, Color::Rgb(10, 20, 30));
    assert!(a.bold, "parametrar efter truecolor ska tolkas");
    assert_eq!(t.cell(0, 1).style.bg, Color::Rgb(40, 50, 60));
    assert_eq!(t.cell(0, 2).style.fg, Color::Rgb(7, 8, 9));
}

// ---------------------------------------------------------------------------
// Scrollning och scrollregioner
// ---------------------------------------------------------------------------

#[test]
fn scroll_region_scrolls_only_inside() {
    let mut t = term(10, 5);
    fill_rows(&mut t);
    feed(&mut t, "\x1b[2;4r");
    assert_eq!(t.scroll_region(), (1, 3));
    assert_eq!(cursor(&t), (0, 0), "DECSTBM flyttar markören hem");
    feed(&mut t, "\x1b[4;1H\nX");
    assert_eq!(t.screen_text(), "r0\nr2\nr3\nX\nr4");
    assert_eq!(
        t.scrollback_len(),
        0,
        "region som inte börjar överst går inte till historiken"
    );
}

#[test]
fn reverse_index_at_region_top_scrolls_down() {
    let mut t = term(10, 5);
    fill_rows(&mut t);
    feed(&mut t, "\x1b[2;4r\x1b[2;1H\x1bM");
    assert_eq!(t.screen_text(), "r0\n\nr1\nr2\nr4");
}

#[test]
fn scroll_up_down_csi() {
    let mut t = term(10, 4);
    fill_rows(&mut t);
    feed(&mut t, "\x1b[2S");
    assert_eq!(t.screen_text(), "r2\nr3\n\n");
    feed(&mut t, "\x1b[1T");
    assert_eq!(t.screen_text(), "\nr2\nr3\n");
}

#[test]
fn insert_and_delete_lines_in_region() {
    let mut t = term(10, 5);
    fill_rows(&mut t);
    feed(&mut t, "\x1b[1;4r\x1b[2;3H\x1b[L");
    assert_eq!(t.screen_text(), "r0\n\nr1\nr2\nr4");
    assert_eq!(t.cursor_col(), 0);
    feed(&mut t, "\x1b[2M");
    assert_eq!(t.screen_text(), "r0\nr2\n\n\nr4");
    // Utanför regionen: ingen effekt.
    feed(&mut t, "\x1b[5;1H\x1b[L");
    assert_eq!(t.row_text(4), "r4");
}

#[test]
fn origin_mode() {
    let mut t = term(10, 6);
    feed(&mut t, "\x1b[3;5r\x1b[?6h");
    assert!(t.origin_mode());
    assert_eq!(cursor(&t), (2, 0));
    feed(&mut t, "\x1b[2;3H");
    assert_eq!(cursor(&t), (3, 2));
    feed(&mut t, "\x1b[99;1H");
    assert_eq!(cursor(&t), (4, 0), "begränsas till regionen");
    t.take_responses();
    feed(&mut t, "\x1b[6n");
    assert_eq!(t.take_responses(), b"\x1b[3;1R");
    feed(&mut t, "\x1b[?6l");
    assert_eq!(cursor(&t), (0, 0));
}

#[test]
fn scrollback_capture_and_limit() {
    let mut t = term(10, 3);
    for i in 1..=5 {
        feed(&mut t, &format!("l{i}\r\n"));
    }
    // 5 rader + tom rad med markören: 3 rader till historiken.
    assert_eq!(t.scrollback_len(), 3);
    assert_eq!(t.line(0).unwrap().text(), "l1");
    assert_eq!(t.line(2).unwrap().text(), "l3");
    assert_eq!(t.screen_text(), "l4\nl5\n");

    let mut t = Terminal::with_scrollback(10, 2, 3);
    for i in 0..10 {
        feed(&mut t, &format!("x{i}\r\n"));
    }
    assert_eq!(t.scrollback_len(), 3);
    assert_eq!(t.line(0).unwrap().text(), "x6");
    assert_eq!(t.scrollback_limit(), 3);
}

#[test]
fn default_scrollback_is_ten_thousand() {
    let t = term(10, 3);
    assert_eq!(t.scrollback_limit(), 10_000);
}

#[test]
fn display_offset_and_visible_rows() {
    let mut t = term(10, 2);
    for i in 0..6 {
        feed(&mut t, &format!("{i}\r\n"));
    }
    feed(&mut t, "now");
    assert_eq!(t.scrollback_len(), 5);
    assert_eq!(t.visible_row(1).text(), "now");
    t.scroll_display(2);
    assert_eq!(t.display_offset(), 2);
    assert_eq!(t.visible_row(0).text(), "3");
    assert_eq!(t.visible_row(1).text(), "4");
    // Ny utdata behåller den bakåtscrollade vyn stilla.
    feed(&mut t, "\r\nmore");
    assert_eq!(t.display_offset(), 3);
    assert_eq!(t.visible_row(0).text(), "3");
    t.scroll_display(100);
    assert_eq!(t.display_offset(), t.scrollback_len());
    t.scroll_to_bottom();
    assert_eq!(t.visible_row(1).text(), "more");
}

// ---------------------------------------------------------------------------
// Alternativ skärm
// ---------------------------------------------------------------------------

#[test]
fn alternate_screen_1049_saves_and_restores() {
    let mut t = term(20, 4);
    feed(&mut t, "primary\r\n$ \x1b[1;32m");
    let before = cursor(&t);
    feed(&mut t, "\x1b[?1049h");
    assert!(t.alt_screen_active());
    assert_eq!(t.screen_text(), "\n\n\n");
    feed(&mut t, "\x1b[0m\x1b[H\x1b[2Jfullscreen app\r\n\n\n\n\n\n");
    assert_eq!(
        t.scrollback_len(),
        0,
        "alternativ skärm fyller inte historiken"
    );
    feed(&mut t, "\x1b[?1049l");
    assert!(!t.alt_screen_active());
    assert_eq!(t.row_text(0), "primary");
    assert_eq!(t.row_text(1), "$");
    assert_eq!(cursor(&t), before);
    feed(&mut t, "X");
    assert_eq!(
        t.cell(1, 2).style.fg,
        Color::Indexed(2),
        "attribut återställs"
    );
}

#[test]
fn alternate_screen_47_and_1047() {
    let mut t = term(10, 2);
    feed(&mut t, "main");
    feed(&mut t, "\x1b[?47h");
    assert!(t.alt_screen_active());
    feed(&mut t, "\x1b[Halt");
    feed(&mut t, "\x1b[?47l");
    assert_eq!(t.row_text(0), "main");
    // 47 rensar inte alternativ skärm vid återinträde.
    feed(&mut t, "\x1b[?47h");
    assert_eq!(t.row_text(0), "alt");
    // 1047 rensar vid utträde.
    feed(&mut t, "\x1b[?47l\x1b[?1047h\x1b[Hx\x1b[?1047l\x1b[?47h");
    assert_eq!(t.row_text(0), "");
}

// ---------------------------------------------------------------------------
// Svar, lägen, titel
// ---------------------------------------------------------------------------

#[test]
fn dsr_and_da_replies() {
    let mut t = term(20, 10);
    feed(&mut t, "\x1b[3;7H\x1b[6n");
    assert_eq!(t.take_responses(), b"\x1b[3;7R");
    assert!(t.take_responses().is_empty());
    feed(&mut t, "\x1b[5n");
    assert_eq!(t.take_responses(), b"\x1b[0n");
    feed(&mut t, "\x1b[c");
    assert_eq!(t.take_responses(), b"\x1b[?62;22c");
    feed(&mut t, "\x1b[>c");
    assert_eq!(t.take_responses(), b"\x1b[>1;10;0c");
}

#[test]
fn mode_flags() {
    let mut t = term(10, 2);
    assert!(t.cursor_visible());
    feed(&mut t, "\x1b[?25l\x1b[?2004h\x1b[?1h\x1b=");
    assert!(!t.cursor_visible());
    assert!(t.bracketed_paste());
    assert!(t.app_cursor());
    assert!(t.app_keypad());
    feed(&mut t, "\x1b[?25h\x1b[?2004l\x1b[?1l\x1b>");
    assert!(t.cursor_visible());
    assert!(!t.bracketed_paste());
    assert!(!t.app_cursor());
    assert!(!t.app_keypad());
    feed(&mut t, "\x1b[5 q");
    assert_eq!(t.cursor_shape(), CursorShape::Bar);
    feed(&mut t, "\x1b[?1000h\x1b[?1006h");
    assert_eq!(t.mouse_mode(), remotish_term::MouseMode::Click);
    assert!(t.sgr_mouse());
}

#[test]
fn title_via_osc() {
    let mut t = term(10, 2);
    feed(&mut t, "\x1b]0;user@host: ~\x07");
    assert_eq!(t.title(), "user@host: ~");
    assert!(t.take_title_changed());
    assert!(!t.take_title_changed());
    feed(&mut t, "\x1b]2;vim; test\x1b\\");
    assert_eq!(t.title(), "vim; test");
    assert_eq!(t.screen_text(), "\n", "OSC skriver inget på skärmen");
}

#[test]
fn bell_flag() {
    let mut t = term(10, 2);
    assert!(!t.take_bell());
    feed(&mut t, "a\x07");
    assert!(t.take_bell());
    assert!(!t.take_bell());
    assert_eq!(t.row_text(0), "a");
}

#[test]
fn dec_special_graphics() {
    let mut t = term(10, 2);
    feed(&mut t, "\x1b(0lqk\x1b(Bq");
    assert_eq!(t.row_text(0), "┌─┐q");
    feed(&mut t, "\r\n\x1b)0a\x0eqx\x0fq");
    assert_eq!(t.row_text(1), "a─│q");
}

#[test]
fn full_reset() {
    let mut t = term(10, 3);
    feed(&mut t, "x\r\ny\r\nz\r\nw\x1b[31m\x1b[?25l\x1b[2;3r");
    feed(&mut t, "\x1bc");
    assert_eq!(t.screen_text(), "\n\n");
    assert!(t.cursor_visible());
    assert_eq!(t.scroll_region(), (0, 2));
    assert_eq!(t.current_style(), Default::default());
    assert_eq!(t.scrollback_len(), 1, "historiken behålls");
}

// ---------------------------------------------------------------------------
// Breda tecken
// ---------------------------------------------------------------------------

#[test]
fn wide_characters_occupy_two_cells() {
    let mut t = term(10, 2);
    feed(&mut t, "a漢b");
    assert_eq!(t.cell(0, 1).ch, '漢');
    assert_eq!(t.cell(0, 1).width, 2);
    assert!(t.cell(0, 2).is_wide_continuation());
    assert_eq!(t.cell(0, 3).ch, 'b');
    assert_eq!(t.cursor_col(), 4);
    assert_eq!(t.row_text(0), "a漢b");
}

#[test]
fn wide_character_at_last_column_wraps() {
    let mut t = term(5, 2);
    feed(&mut t, "abcd漢");
    assert_eq!(t.row_text(0), "abcd");
    assert!(t.screen_row(0).is_wrapped());
    assert_eq!(t.row_text(1), "漢");
    assert_eq!(cursor(&t), (1, 2));
}

#[test]
fn overwriting_half_of_wide_character() {
    let mut t = term(10, 2);
    feed(&mut t, "漢字\x1b[1;2Hx");
    assert_eq!(t.cell(0, 0).ch, ' ');
    assert_eq!(t.cell(0, 0).width, 1);
    assert_eq!(t.cell(0, 1).ch, 'x');
    assert_eq!(t.cell(0, 2).ch, '字');
    feed(&mut t, "\x1b[1;3Hy");
    assert_eq!(t.row_text(0), " xy");
}

#[test]
fn combining_marks_are_ignored_without_corrupting_grid() {
    let mut t = term(10, 1);
    feed(&mut t, "e\u{301}x");
    assert_eq!(t.row_text(0), "ex");
}

// ---------------------------------------------------------------------------
// Storleksändring
// ---------------------------------------------------------------------------

#[test]
fn resize_columns_truncate_and_extend() {
    let mut t = term(10, 3);
    feed(&mut t, "0123456789\r\nab");
    t.resize(5, 3);
    assert_eq!(t.cols(), 5);
    assert_eq!(t.row_text(0), "01234");
    assert_eq!(t.screen_row(0).len(), 5);
    t.resize(12, 3);
    assert_eq!(t.screen_row(0).len(), 12);
    assert_eq!(t.row_text(0), "01234");
    feed(&mut t, "\x1b[1;12HZ");
    assert_eq!(t.cell(0, 11).ch, 'Z');
}

#[test]
fn resize_rows_pushes_to_scrollback_and_pulls_back() {
    let mut t = term(10, 5);
    feed(&mut t, "a\r\nb\r\nc\r\nd\r\ne");
    assert_eq!(cursor(&t), (4, 1));
    t.resize(10, 3);
    assert_eq!(t.rows(), 3);
    assert_eq!(t.screen_text(), "c\nd\ne");
    assert_eq!(t.scrollback_len(), 2);
    assert_eq!(cursor(&t), (2, 1));
    t.resize(10, 5);
    assert_eq!(t.screen_text(), "a\nb\nc\nd\ne");
    assert_eq!(t.scrollback_len(), 0);
    assert_eq!(cursor(&t), (4, 1));
}

#[test]
fn resize_rows_drops_empty_lines_below_cursor_first() {
    let mut t = term(10, 5);
    feed(&mut t, "prompt");
    t.resize(10, 2);
    assert_eq!(t.row_text(0), "prompt");
    assert_eq!(t.scrollback_len(), 0);
    assert_eq!(cursor(&t), (0, 6));
}

#[test]
fn resize_cuts_wide_character_cleanly() {
    let mut t = term(4, 1);
    feed(&mut t, "ab漢");
    t.resize(3, 1);
    assert_eq!(t.row_text(0), "ab");
    assert_eq!(t.cell(0, 2).width, 1);
}

#[test]
fn resize_resets_scroll_region_and_clamps_cursor() {
    let mut t = term(20, 10);
    feed(&mut t, "\x1b[2;5r\x1b[10;20H");
    t.resize(8, 4);
    assert_eq!(t.scroll_region(), (0, 3));
    assert!(t.cursor_row() < 4 && t.cursor_col() < 8);
    // Det går fortfarande att skriva överallt.
    feed(&mut t, "\x1b[4;8HX");
    assert_eq!(t.cell(3, 7).ch, 'X');
}

#[test]
fn resize_while_in_alternate_screen() {
    let mut t = term(10, 4);
    feed(&mut t, "keep\x1b[?1049h\x1b[4;1Hbottom");
    t.resize(10, 2);
    assert_eq!(t.row_text(1), "bottom");
    t.resize(10, 6);
    feed(&mut t, "\x1b[?1049l");
    assert_eq!(t.row_text(0), "keep");
    assert_eq!(t.rows(), 6);
}

// ---------------------------------------------------------------------------
// Realistisk inspelning
// ---------------------------------------------------------------------------

#[test]
fn realistic_session_prompt_ls_color_and_clear() {
    let mut t = term(60, 8);
    // Bash-prompt med titel, färger och bracketed paste, sedan `ls --color`.
    let capture = concat!(
        "\x1b]0;thomas@server: ~\x07",
        "\x1b[?2004h",
        "\x1b[01;32mthomas@server\x1b[00m:\x1b[01;34m~\x1b[00m$ ",
        "ls --color\r\n",
        "\x1b[?2004l\r",
        "\x1b[0m\x1b[01;34mbin\x1b[0m  \x1b[01;34mdocs\x1b[0m  ",
        "\x1b[01;32mrun.sh\x1b[0m  notes.txt  \x1b[01;36mlink\x1b[0m\r\n",
        "\x1b]0;thomas@server: ~\x07",
        "\x1b[?2004h",
        "\x1b[01;32mthomas@server\x1b[00m:\x1b[01;34m~\x1b[00m$ ",
    );
    t.feed(capture.as_bytes());
    assert_eq!(t.title(), "thomas@server: ~");
    assert!(t.bracketed_paste());
    assert_eq!(t.row_text(0), "thomas@server:~$ ls --color");
    assert_eq!(t.row_text(1), "bin  docs  run.sh  notes.txt  link");
    assert_eq!(t.row_text(2), "thomas@server:~$");
    // Färger: prompt grön+fet, "bin" blå+fet, notes.txt standard.
    let p = t.cell(0, 0).style;
    assert!(p.bold);
    assert_eq!(p.fg, Color::Indexed(2));
    assert_eq!(t.cell(0, 13).style, Default::default()); // ':'
    assert_eq!(t.cell(1, 0).style.fg, Color::Indexed(4));
    assert_eq!(t.cell(1, 11).style.fg, Color::Indexed(2)); // run.sh
    assert_eq!(t.cell(1, 19).style, Default::default()); // notes.txt
    assert_eq!(t.cell(1, 30).style.fg, Color::Indexed(6)); // link
    assert_eq!(cursor(&t), (2, 17));

    // Användaren kör `clear`.
    let clear = concat!(
        "clear\r\n",
        "\x1b[?2004l\r",
        "\x1b[H\x1b[2J\x1b[3J",
        "\x1b[?2004h",
        "\x1b[01;32mthomas@server\x1b[00m:\x1b[01;34m~\x1b[00m$ ",
    );
    t.feed(clear.as_bytes());
    assert_eq!(t.screen_text(), "thomas@server:~$\n\n\n\n\n\n\n");
    assert_eq!(t.scrollback_len(), 0);
    assert_eq!(cursor(&t), (0, 17));
    assert!(t.take_responses().is_empty());
}

#[test]
fn realistic_fullscreen_app_with_status_line() {
    // Typiskt mönster för less/vim: alternativ skärm, scrollregion och statusrad.
    let mut t = term(20, 5);
    feed(&mut t, "$ less file\r\n");
    let seq = concat!(
        "\x1b[?1049h\x1b[22;0;0t\x1b[?1h\x1b=",
        "\x1b[H\x1b[2J",
        "line 1\r\nline 2\r\nline 3\r\nline 4\r\n",
        "\x1b[7mfile (END)\x1b[27m\x1b[K",
        "\x1b[1;4r\x1b[4;1H\n\x1b[4;1Hline 5\x1b[r\x1b[5;11H",
    );
    t.feed(seq.as_bytes());
    assert!(t.app_cursor());
    assert_eq!(
        t.screen_text(),
        "line 2\nline 3\nline 4\nline 5\nfile (END)"
    );
    assert!(t.cell(4, 0).style.inverse);
    feed(&mut t, "\r\x1b[K\x1b[?1l\x1b>\x1b[?1049l");
    assert!(!t.app_cursor());
    assert_eq!(t.row_text(0), "$ less file");
    assert_eq!(cursor(&t), (1, 0));
}
