//! Synkroniserade mappar i Remotish.
//!
//! * [`ad`] hämtar datorobjekt från Active Directory (LDAP) och [`apply_ad_sync`] fyller en
//!   anslutningsmapp med en anslutning per dator.
//! * [`keepass`] läser en KeePass-databas (`.kdbx`) och [`apply_vault_sync`] fyller en
//!   mapp med inloggningsuppgifter, med lösenorden DPAPI-skyddade.
//!
//! * [`csv`] kör CSV-synken (`Sync_Csv`) med inställningarna ur mappens synkblock (det lagrade
//!   formatet som [`rocket`] läser).
//!
//! Synkroniseringen är idempotent. Objekt som synken skapar märks med `Item.external_id`
//! (objectGUID för AD-datorer, postens UUID för KeePass-poster, och ett prefix för
//! undermappar). Vid omsynk matchas befintliga objekt på `external_id`; bara objekt som synken
//! själv har skapat (har `external_id` och ligger under synkmappen) uppdateras eller tas bort.
//! Objekt som användaren själv lagt i mappen lämnas orörda.

pub mod ad;
pub mod csv;
pub mod keepass;
pub mod rocket;
pub mod rocket_ad;

mod engine;

pub use ad::{
    AdComputer, AdSource, AdSyncOptions, apply_ad_sync, apply_ad_sync_with_options, fetch_computers,
};
pub use keepass::{VaultEntry, apply_vault_sync};

/// Resultat av en synkronisering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Nya objekt (anslutningar/inloggningsuppgifter, ej mappar).
    pub added: usize,
    /// Befintliga objekt som ändrades (namn, värd, beskrivning, plats, lösenord …).
    pub updated: usize,
    /// Objekt som togs bort eftersom de inte längre finns i källan.
    pub removed: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("LDAP-fel: {0}")]
    Ldap(#[from] ldap3::LdapError),
    #[error("ogiltig AD-källa: {0}")]
    InvalidSource(String),
    #[error("kunde inte läsa {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("fel lösenord eller nyckelfil för KeePass-databasen")]
    WrongKey,
    #[error("kunde inte öppna KeePass-databasen: {0}")]
    KeePass(String),
    #[error(transparent)]
    Core(#[from] remotish_core::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
