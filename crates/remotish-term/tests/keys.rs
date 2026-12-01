//! Tester av tangentkodning.

use remotish_term::{Key, Modifiers, encode_key};

fn enc(key: Key, mods: Modifiers, app: bool) -> Vec<u8> {
    encode_key(key, mods, app).expect("kodning")
}

#[test]
fn arrows_normal_and_application_mode() {
    let none = Modifiers::NONE;
    assert_eq!(enc(Key::Up, none, false), b"\x1b[A");
    assert_eq!(enc(Key::Down, none, false), b"\x1b[B");
    assert_eq!(enc(Key::Right, none, false), b"\x1b[C");
    assert_eq!(enc(Key::Left, none, false), b"\x1b[D");
    assert_eq!(enc(Key::Up, none, true), b"\x1bOA");
    assert_eq!(enc(Key::Down, none, true), b"\x1bOB");
    assert_eq!(enc(Key::Right, none, true), b"\x1bOC");
    assert_eq!(enc(Key::Left, none, true), b"\x1bOD");
}

#[test]
fn home_end() {
    let none = Modifiers::NONE;
    assert_eq!(enc(Key::Home, none, false), b"\x1b[H");
    assert_eq!(enc(Key::End, none, false), b"\x1b[F");
    assert_eq!(enc(Key::Home, none, true), b"\x1bOH");
    assert_eq!(enc(Key::End, none, true), b"\x1bOF");
}

#[test]
fn modified_cursor_keys_use_csi_parameters() {
    assert_eq!(enc(Key::Up, Modifiers::SHIFT, true), b"\x1b[1;2A");
    assert_eq!(enc(Key::Right, Modifiers::CTRL, false), b"\x1b[1;5C");
    assert_eq!(enc(Key::Left, Modifiers::ALT, false), b"\x1b[1;3D");
    let all = Modifiers {
        shift: true,
        ctrl: true,
        alt: true,
    };
    assert_eq!(enc(Key::End, all, false), b"\x1b[1;8F");
}

#[test]
fn editing_keys() {
    let none = Modifiers::NONE;
    assert_eq!(enc(Key::Insert, none, false), b"\x1b[2~");
    assert_eq!(enc(Key::Delete, none, false), b"\x1b[3~");
    assert_eq!(enc(Key::PageUp, none, false), b"\x1b[5~");
    assert_eq!(enc(Key::PageDown, none, false), b"\x1b[6~");
    assert_eq!(enc(Key::Delete, Modifiers::CTRL, false), b"\x1b[3;5~");
}

#[test]
fn function_keys() {
    let none = Modifiers::NONE;
    assert_eq!(enc(Key::F(1), none, false), b"\x1bOP");
    assert_eq!(enc(Key::F(2), none, false), b"\x1bOQ");
    assert_eq!(enc(Key::F(3), none, false), b"\x1bOR");
    assert_eq!(enc(Key::F(4), none, false), b"\x1bOS");
    let expect: [&[u8]; 8] = [
        b"\x1b[15~",
        b"\x1b[17~",
        b"\x1b[18~",
        b"\x1b[19~",
        b"\x1b[20~",
        b"\x1b[21~",
        b"\x1b[23~",
        b"\x1b[24~",
    ];
    for (i, e) in expect.iter().enumerate() {
        assert_eq!(enc(Key::F(5 + i as u8), none, false), *e);
    }
    assert_eq!(enc(Key::F(1), Modifiers::SHIFT, false), b"\x1b[1;2P");
    assert_eq!(enc(Key::F(5), Modifiers::CTRL, false), b"\x1b[15;5~");
    assert_eq!(encode_key(Key::F(13), none, false), None);
    assert_eq!(encode_key(Key::F(0), none, false), None);
}

#[test]
fn simple_keys() {
    let none = Modifiers::NONE;
    assert_eq!(enc(Key::Enter, none, false), b"\r");
    assert_eq!(enc(Key::Backspace, none, false), b"\x7f");
    assert_eq!(enc(Key::Backspace, Modifiers::CTRL, false), b"\x08");
    assert_eq!(enc(Key::Tab, none, false), b"\t");
    assert_eq!(enc(Key::Tab, Modifiers::SHIFT, false), b"\x1b[Z");
    assert_eq!(enc(Key::Escape, none, false), b"\x1b");
}

#[test]
fn ctrl_letters_and_symbols() {
    let ctrl = Modifiers::CTRL;
    assert_eq!(enc(Key::Char('a'), ctrl, false), b"\x01");
    assert_eq!(enc(Key::Char('c'), ctrl, false), b"\x03");
    assert_eq!(enc(Key::Char('Z'), ctrl, false), b"\x1a");
    assert_eq!(enc(Key::Char(' '), ctrl, false), b"\x00");
    assert_eq!(enc(Key::Char('['), ctrl, false), b"\x1b");
    assert_eq!(enc(Key::Char('\\'), ctrl, false), b"\x1c");
    assert_eq!(enc(Key::Char(']'), ctrl, false), b"\x1d");
    assert_eq!(enc(Key::Char('_'), ctrl, false), b"\x1f");
    assert_eq!(enc(Key::Char('?'), ctrl, false), b"\x7f");
}

#[test]
fn alt_prefixes_escape() {
    let alt = Modifiers::ALT;
    assert_eq!(enc(Key::Char('x'), alt, false), b"\x1bx");
    assert_eq!(enc(Key::Char('å'), alt, false), "\x1bå".as_bytes());
    assert_eq!(enc(Key::Backspace, alt, false), b"\x1b\x7f");
    assert_eq!(enc(Key::Enter, alt, false), b"\x1b\r");
    let ctrl_alt = Modifiers {
        shift: false,
        ctrl: true,
        alt: true,
    };
    assert_eq!(enc(Key::Char('b'), ctrl_alt, false), b"\x1b\x02");
}

#[test]
fn plain_chars_are_utf8() {
    assert_eq!(enc(Key::Char('a'), Modifiers::NONE, false), b"a");
    assert_eq!(enc(Key::Char('€'), Modifiers::NONE, false), "€".as_bytes());
}
