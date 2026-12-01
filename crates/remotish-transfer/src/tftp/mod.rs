//! Inbyggd TFTP-server (RFC 1350) som serverar en katalog.
//!
//! Stöd: läsning (RRQ) och skrivning (WRQ), lägena octet och netascii,
//! optionerna `blksize` (RFC 2348), `timeout` och `tsize` (RFC 2349) via OACK
//! (RFC 2347). Sökvägar som pekar utanför rotkatalogen avvisas.

pub mod packet;
mod path;
mod server;

pub use packet::{ErrorCode, Mode, Packet, PacketError};
pub use path::{PathError, resolve_path};
pub use server::{TftpConfig, TftpEvent, TftpServer, TftpServerHandle};
