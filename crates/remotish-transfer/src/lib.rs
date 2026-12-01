//! Filöverföring för Remotish-terminalen (inbyggda protokoll).
//!
//! * [`zmodem`] – ZMODEM-sändare och -mottagare som rena tillståndsmaskiner
//!   ("sans-IO"). Appen matar in bytes från sessionen (SSH/Telnet/seriell) och
//!   skickar ut de bytes som maskinen producerar.
//! * [`xymodem`] – XMODEM (checksumma/CRC-16), XMODEM-1K och YMODEM (batch) med
//!   samma form som ZMODEM-maskinerna.
//! * [`kermit`] – grundläggande Kermit (korta paket, kontrolltecken-citering,
//!   8-bitsprefix, upprepningsprefix, kontrolltyp 1–3).
//! * [`tftp`] – en asynkron TFTP-server (RFC 1350, med RFC 2347/2348/2349-optioner)
//!   som serverar en konfigurerad katalog, t.ex. för nätverksutrustning.
//!
//! Alla protokoll delar [`OutgoingFile`], [`ReceiveSink`] (med [`DirectorySink`]
//! och [`MemorySink`]) samt händelsetypen [`TransferEvent`].

pub mod kermit;
pub mod tftp;
pub mod xymodem;
pub mod zmodem;

pub use zmodem::{
    DirectorySink, FileInfo, MemorySink, OutgoingFile, ReceiveSink, ZmodemEvent as TransferEvent,
};
