//! Terminalemulatorkärna (xterm-kompatibel delmängd) för Remotish.
//!
//! - [`Terminal`]: rutnät, scrollbuffert, alternativ skärm, scrollregioner m.m.
//!   Mata in bytes med [`Terminal::feed`], hämta svar med [`Terminal::take_responses`].
//! - [`encode_key`]: översätter tangenttryckningar till bytes.
//! - [`LogWriter`]: sessionslogg med valfri tidsstämpel per rad.
//! - [`emulation`]: VT100/VT102/VT220/VT320, Linux, ANSI, SCO ANSI, Wyse 50/60 och TVI910/925
//!   översätts till xterm-sekvenser; tangenter och DA-svar per emulering. [`tn3270`]: TN3270E.
//! - `widget` (feature `egui`, på som standard): [`widget::TerminalView`] som ritar terminalen i egui.

mod cell;
pub mod charset;
pub mod emulation;
mod keys;
mod log;
mod selection;
mod term;
pub mod tn3270;
pub mod wyse;

#[cfg(feature = "egui")]
pub mod widget;

pub use cell::{Cell, Color, Row, Style};
pub use charset::Charset;
pub use emulation::{EmuKey, EmuMods, Emulation, FilterOptions, KeyModes, KeyOutput, LocalAction, StreamFilter, encode_emu_key};
pub use keys::{Key, Modifiers, encode_key};
pub use log::{Clock, LogWriter};
pub use selection::{Point, Selection};
pub use term::{CursorShape, DEFAULT_SCROLLBACK, MouseMode, Terminal};
