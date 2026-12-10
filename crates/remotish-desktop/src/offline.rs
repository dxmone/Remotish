//! Offlineläge för Rocket-databaser, med ändringar offline och synk när databasen nås igen.
//!
//! Beteende:
//! * Miljöns läge sparas som en lokal kopia med användarens id och identitet, så att behörigheterna
//!   kan prövas offline.
//! * Kan databasen inte nås vid start och en offlinekopia finns frågar Remotish om arbetet ska
//!   fortsätta offline och läser i så fall kopian.
//! * "Byt till offlineläge" kräver den globala `OfflineMode`. Offline är statusraden röd och import
//!   och kontobyte avstängda.
//! * **Ändringar offline:** varje skrivning (objekt, egenskapsblock, användning, sortering, roller,
//!   loggposter) köas med åtgärd (lägg till, uppdatera, ta bort, kopiera), mål, tidsstämpel (UTC),
//!   löpnummer och postens läge före och efter. Ändringarna begränsas inte utöver de vanliga
//!   behörigheterna (kopian innehåller behörighetsdatan).
//! * **Återanslutning:** finns ändringar (även vid start) visas synkdialogen: en rad per ändring,
//!   nyast först, med kolumnerna tid, åtgärd, mål och detaljer, ikryssad som standard. Finns objektet
//!   inte längre i databasen (objekt som skapats offline räknas som befintliga) visas
//!   "Okänt/borttaget" med symbolen för borttaget och raden kan inte kryssas i. Skiljer sig
//!   databasens värde för ett egenskapsblock från ändringens gamla värde visas en varningssymbol
//!   ("ändrat i databasen") men raden är fortfarande ikryssad.
//! * "Synka": i en transaktion tillämpas varje ikryssad ändring med de vanliga procedurerna (rader
//!   vars objekt saknas hoppas över), sedan tas ändringsfilen bort. Vid fel rullas allt tillbaka med
//!   ett felmeddelande; ändringarna finns kvar. "Avbryt" frågar (alla ändringar kastas) och tar bort
//!   ändringsfilen.
//!
//! Remotish sparar en offlinekopia per databas i
//! `<datakatalog>/offline/<nyckel>.bin` och ändringarna i `<nyckel>.changes.bin`, båda skyddade med
//! DPAPI för den inloggade Windows-användaren (`remotish_core::secret::protect_bytes`). Kopian är alltid
//! databasens läge vid senaste kontakt; ändringar offline spelas upp på den när miljön öppnas, och varje
//! ändring bär postens läge i kopian för konfliktkontrollen. Andra användares personliga rader sparas
//! inte i kopian (de används aldrig).

use crate::commands::Shared;
use crate::controller::{Backend, Controller, data_dir};
use crate::envs::SqlForm;
use crate::rights::{Guard, current_user};
use remotish_core::{Change, Snapshot, secret, security};
use remotish_store_rocket_sql::RocketSqlStore;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{Emitter, State};
use uuid::Uuid;

type R<T> = Result<T, String>;

/// En Rocket-databas som miljön kom från (för offlinekopian och återanslutning). Lösenordet hålls
/// bara i minnet och sparas aldrig i kopian.
#[derive(Debug, Clone, PartialEq)]
pub struct OfflineTarget {
    pub form: SqlForm,
    pub name: String,
}

/// Innehållet i en offlinekopia.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfflineCache {
    pub version: u32,
    pub name: String,
    /// När kopian sparades (lokal tid, RFC 3339).
    pub saved_at: String,
    /// Databasen (utan lösenord och token).
    pub server: String,
    pub instance: String,
    pub port: String,
    pub database: String,
    pub snapshot: Snapshot,
}

/// En ändring som gjorts offline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OfflineChange {
    /// Löpnummer, ordnar ändringar med samma tid.
    pub counter: u64,
    /// UTC, RFC 3339.
    pub timestamp: String,
    pub change: Change,
    /// Postens läge i kopian innan ändringen: objektet, blockets data eller
    /// användningen. `None` = posten fanns inte (ny offline).
    pub old: Option<serde_json::Value>,
}

/// Nyckeln för en databas: server, instans, port och databas (skiftlägesokänsligt).
pub fn cache_key(form: &SqlForm) -> String {
    let text = format!("{}|{}|{}|{}", form.server.trim(), form.instance.trim(), form.port.trim(), form.database.trim()).to_lowercase();
    // FNV-1a 64 bitar: stabilt mellan körningar och versioner.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

pub fn cache_path(dir: &Path, form: &SqlForm) -> PathBuf {
    dir.join("offline").join(format!("{}.bin", cache_key(form)))
}

pub fn changes_path(dir: &Path, form: &SqlForm) -> PathBuf {
    dir.join("offline").join(format!("{}.changes.bin", cache_key(form)))
}

/// Skriver skyddad data atomiskt (först en tillfällig fil).
fn write_protected(path: &Path, json: &[u8]) -> R<()> {
    let protected = secret::protect_bytes(json).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Kunde inte skapa {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, protected).map_err(|e| format!("Kunde inte spara {}: {e}", path.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("Kunde inte spara {}: {e}", path.display()))?;
    Ok(())
}

/// Sparar en offlinekopia (DPAPI-skyddad). Andra användares personliga rader tas inte med.
pub fn save_cache(dir: &Path, target: &OfflineTarget, snapshot: &Snapshot) -> R<PathBuf> {
    let f = &target.form;
    let user = current_user(snapshot).user_id;
    let cache = OfflineCache {
        version: 1,
        name: target.name.clone(),
        saved_at: chrono::Local::now().to_rfc3339(),
        server: f.server.trim().into(),
        instance: f.instance.trim().into(),
        port: f.port.trim().into(),
        database: f.database.trim().into(),
        snapshot: snapshot.without_other_users(user),
    };
    let json = serde_json::to_vec(&cache).map_err(|e| e.to_string())?;
    let path = cache_path(dir, f);
    write_protected(&path, &json)?;
    Ok(path)
}

/// Läser offlinekopian för databasen, om den finns.
pub fn load_cache(dir: &Path, form: &SqlForm) -> R<Option<OfflineCache>> {
    let path = cache_path(dir, form);
    let Ok(bytes) = std::fs::read(&path) else { return Ok(None) };
    let json = secret::unprotect_bytes(&bytes).map_err(|e| format!("Offlinekopian kunde inte läsas (den är skyddad för en annan Windows-användare eller dator): {e}"))?;
    let mut cache: OfflineCache = serde_json::from_slice(&json).map_err(|e| format!("Offlinekopian är skadad: {e}"))?;
    cache.snapshot.refresh_summaries();
    Ok(Some(cache))
}

/// Ändringar som gjorts offline och ännu inte synkats.
pub fn load_changes(dir: &Path, form: &SqlForm) -> R<Vec<OfflineChange>> {
    let Ok(bytes) = std::fs::read(changes_path(dir, form)) else { return Ok(Vec::new()) };
    let json = secret::unprotect_bytes(&bytes).map_err(|e| format!("Offlineändringarna kunde inte läsas: {e}"))?;
    serde_json::from_slice(&json).map_err(|e| format!("Offlineändringarna är skadade: {e}"))
}

/// Sparar ändringslistan; en tom lista tar bort filen.
pub fn save_changes(dir: &Path, form: &SqlForm, changes: &[OfflineChange]) -> R<()> {
    let path = changes_path(dir, form);
    if changes.is_empty() {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    let json = serde_json::to_vec(changes).map_err(|e| e.to_string())?;
    write_protected(&path, &json)
}

/// Postens läge i `base` för en ändring.
pub fn old_state(base: &Snapshot, change: &Change) -> Option<serde_json::Value> {
    let item = |id: Uuid| base.items.iter().find(|i| i.id == id).and_then(|i| serde_json::to_value(i).ok());
    let block = |item: Uuid, user: Uuid, role: Uuid| {
        base.properties.iter().find(|p| p.item_id == item && p.user_id == user && p.role_property_id == role).map(|p| serde_json::Value::String(p.data.clone()))
    };
    let usage = |item: Uuid, user: Uuid, role: Uuid| base.usage_row(item, role, user).map(|u| serde_json::Value::from(u.usage));
    match change {
        Change::UpsertItem(i) => item(i.id),
        Change::DeleteItem { id, .. } | Change::ChangeItemUser { id, .. } => item(*id),
        Change::UpsertProperty(p) => block(p.item_id, p.user_id, p.role_property_id),
        Change::DeleteProperty { item_id, user_id, role_property_id } => block(*item_id, *user_id, *role_property_id),
        Change::UpsertUsage(u) => usage(u.item_id, u.user_id, u.role_property_id),
        Change::DeleteUsage { item_id, user_id, role_property_id } => usage(*item_id, *user_id, *role_property_id),
        Change::DeleteProperties { item_id } => item(*item_id),
        Change::AddRole(r) | Change::RemoveRole(r) => base.roles.contains(r).then(|| serde_json::Value::String(r.role_id.to_string())),
    }
}

/// Objektet en ändring gäller.
fn target_item(change: &Change) -> Uuid {
    match change {
        Change::UpsertItem(i) => i.id,
        Change::DeleteItem { id, .. } | Change::ChangeItemUser { id, .. } => *id,
        Change::UpsertProperty(p) => p.item_id,
        Change::DeleteProperty { item_id, .. } | Change::DeleteProperties { item_id } | Change::DeleteUsage { item_id, .. } => *item_id,
        Change::UpsertUsage(u) => u.item_id,
        Change::AddRole(r) | Change::RemoveRole(r) => r.item_id,
    }
}

/// Lägger till nya ändringar i kön med postens läge i `base` (kopian vid senaste databaskontakt
/// plus tidigare offlineändringar).
pub fn queue_changes(queue: &mut Vec<OfflineChange>, base: &Snapshot, changes: Vec<Change>) {
    let first = queue.last().map(|c| c.counter + 1).unwrap_or(0);
    let now = chrono::Utc::now().to_rfc3339();
    let mut work = base.clone();
    for (counter, change) in (first..).zip(changes) {
        let old = old_state(&work, &change);
        work.apply_change(&change);
        queue.push(OfflineChange { counter, timestamp: now.clone(), change, old });
    }
}

/// Status för en ändring i synkdialogen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncStatus {
    /// Kan tillämpas.
    Ok,
    /// Databasens värde har ändrats sedan kopian (varningssymbol); kan ändå tillämpas.
    Changed,
    /// Objektet finns inte längre i databasen ("Unknown/Deleted"); kan inte tillämpas.
    Deleted,
}

/// En rad i synkdialogen.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncEntry {
    /// Ändringens plats i kön.
    pub index: usize,
    /// Lokal tid.
    pub timestamp: String,
    pub action: &'static str,
    pub destination: &'static str,
    pub details: String,
    pub status: SyncStatus,
}

/// Bedömer köade ändringar mot databasens nuvarande läge, som `OfflineSync.AddDetailsToNode`:
/// objekt som tagits bort i databasen (och inte skapats offline) kan inte synkas; ett block, en
/// användningsrad eller ett objekt vars värde ändrats i databasen sedan kopian markeras. Remotish
/// kontrollerar dessutom att föräldern finns för nya objekt och markerar ändrade objekt, inte bara block.
pub fn evaluate(server: &Snapshot, queue: &[OfflineChange]) -> Vec<SyncEntry> {
    let added: Vec<Uuid> = queue.iter().filter_map(|c| match &c.change {
        Change::UpsertItem(i) if c.old.is_none() => Some(i.id),
        _ => None,
    }).collect();
    let exists = |id: Uuid| server.item(id).is_some() || added.contains(&id);
    let name = |id: Uuid| {
        server
            .item(id)
            .map(|i| i.text.clone())
            .or_else(|| queue.iter().find_map(|c| match &c.change {
                Change::UpsertItem(i) if i.id == id => Some(i.text.clone()),
                _ => None,
            }))
            .unwrap_or_else(|| "Okänt/borttaget".into())
    };
    let mut out: Vec<SyncEntry> = queue
        .iter()
        .enumerate()
        .map(|(index, c)| {
            let item = target_item(&c.change);
            let (action, destination, current, extra) = match &c.change {
                Change::UpsertItem(i) => (
                    if c.old.is_none() { "Tillagd" } else { "Ändrad" },
                    "Objekt",
                    server.items.iter().find(|x| x.id == i.id).and_then(|x| serde_json::to_value(x).ok()),
                    String::new(),
                ),
                Change::DeleteItem { .. } => ("Borttagen", "Objekt", server.items.iter().find(|x| x.id == item).and_then(|x| serde_json::to_value(x).ok()), String::new()),
                Change::ChangeItemUser { .. } => ("Ändrad", "Objekt (ägare)", server.items.iter().find(|x| x.id == item).and_then(|x| serde_json::to_value(x).ok()), String::new()),
                Change::UpsertProperty(p) => (
                    if c.old.is_none() { "Tillagd" } else { "Ändrad" },
                    "Egenskaper",
                    server.properties.iter().find(|x| x.item_id == p.item_id && x.user_id == p.user_id && x.role_property_id == p.role_property_id).map(|x| serde_json::Value::String(x.data.clone())),
                    block_name(p.role_property_id, !p.user_id.is_nil()),
                ),
                Change::DeleteProperty { item_id, user_id, role_property_id } => (
                    "Borttagen",
                    "Egenskaper",
                    server.properties.iter().find(|x| x.item_id == *item_id && x.user_id == *user_id && x.role_property_id == *role_property_id).map(|x| serde_json::Value::String(x.data.clone())),
                    block_name(*role_property_id, !user_id.is_nil()),
                ),
                Change::DeleteProperties { .. } => ("Borttagen", "Egenskaper", None, "alla block".into()),
                Change::UpsertUsage(u) => (
                    if c.old.is_none() { "Tillagd" } else { "Ändrad" },
                    "Användning",
                    server.usage_row(u.item_id, u.role_property_id, u.user_id).map(|x| serde_json::Value::from(x.usage)),
                    format!("{} → {}", block_name(u.role_property_id, !u.user_id.is_nil()), remotish_core::PropertyUsage::from_code(u.usage).label()),
                ),
                Change::DeleteUsage { item_id, user_id, role_property_id } => (
                    "Borttagen",
                    "Användning",
                    server.usage_row(*item_id, *role_property_id, *user_id).map(|x| serde_json::Value::from(x.usage)),
                    block_name(*role_property_id, !user_id.is_nil()),
                ),
                // Målet "roller" (ItemRoles).
                Change::AddRole(r) | Change::RemoveRole(r) => (
                    if matches!(c.change, Change::AddRole(_)) { "Tillagd" } else { "Borttagen" },
                    "Roll",
                    server.roles.contains(r).then(|| serde_json::Value::String(r.role_id.to_string())),
                    remotish_core::roles::info(r.role_id).map(|i| i.name.to_string()).unwrap_or_else(|| r.role_id.to_string()),
                ),
            };
            let parent_missing = matches!(&c.change, Change::UpsertItem(i) if c.old.is_none() && !i.parent_id.is_nil() && !exists(i.parent_id));
            let deleted = !matches!(&c.change, Change::DeleteProperties { .. }) && (!exists(item) || parent_missing);
            let changed = !deleted && !matches!(&c.change, Change::DeleteProperties { .. }) && current != c.old && !added.contains(&item);
            let details = if extra.is_empty() { name(item) } else { format!("{}: {extra}", name(item)) };
            let timestamp = chrono::DateTime::parse_from_rfc3339(&c.timestamp)
                .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|_| c.timestamp.clone());
            SyncEntry {
                index,
                timestamp,
                action,
                destination,
                details,
                status: if deleted { SyncStatus::Deleted } else if changed { SyncStatus::Changed } else { SyncStatus::Ok },
            }
        })
        .collect();
    // Nyast först.
    out.reverse();
    out
}

fn block_name(role: Uuid, personal: bool) -> String {
    use remotish_core::properties::blocks;
    use remotish_core::settings::{REMOTISH_CONNECTION_BLOCK, REMOTISH_CREDENTIAL_BLOCK};
    let base = match role {
        REMOTISH_CONNECTION_BLOCK => "anslutning",
        REMOTISH_CREDENTIAL_BLOCK => "inloggningsuppgift",
        blocks::CRED_ASSIGNMENT => "inloggning",
        blocks::CONNECTION_PRE_POST_APP => "program före/efter",
        blocks::CONNECTION_PROPERTIES => "Rocket-anslutning",
        blocks::SSH_CONNECTION | blocks::TELNET_CONNECTION | blocks::OPENSSH_CONNECTION | blocks::SFTP_CONNECTION | blocks::RDP_CONNECTION | blocks::VNC_CONNECTION
        | remotish_core::properties::REMOTISH_PROTOCOL_SECTION => "protokollinställningar",
        blocks::BASE_SECURITY => "behörigheter",
        _ => "block",
    };
    if personal { format!("{base} (personlig)") } else { base.to_string() }
}

/// Ändringarna som ska skickas till databasen för de valda raderna, i ursprunglig ordning. Rader vars
/// objekt saknas i databasen hoppas över.
pub fn changes_to_apply(entries: &[SyncEntry], queue: &[OfflineChange], selected: &[usize]) -> (Vec<Change>, usize) {
    let mut skipped = 0;
    let mut out = Vec::new();
    for (i, c) in queue.iter().enumerate() {
        if !selected.contains(&i) {
            continue;
        }
        match entries.iter().find(|e| e.index == i) {
            Some(e) if e.status != SyncStatus::Deleted => out.push(c.change.clone()),
            _ => skipped += 1,
        }
    }
    (out, skipped)
}

/// Får användaren arbeta offline i miljön? Den globala behörigheten `OfflineMode` (alltid tillåtet när
/// behörigheterna är avstängda eller för administratörer), prövad mot kopians behörigheter.
pub fn offline_allowed(s: &Snapshot) -> bool {
    Guard::new(s, current_user(s)).global().allows(security::OFFLINE_MODE)
}

/// Ändringar som väntar på synk mot en databas som nu nås igen.
pub struct PendingSync {
    pub target: OfflineTarget,
    pub queue: Vec<OfflineChange>,
}

impl Controller {
    pub fn is_offline(&self) -> bool {
        matches!(self.backend, Backend::RocketSqlOffline { .. })
    }

    /// Databasen som den öppna miljön kommer från (online eller offline).
    pub fn sql_target(&self) -> Option<&OfflineTarget> {
        match &self.backend {
            Backend::RocketSql { offline, .. } => offline.as_ref(),
            Backend::RocketSqlOffline { target, .. } => Some(target),
            _ => None,
        }
    }

    /// Öppnar offlinekopian av en databas. Ändringar som gjorts offline tidigare spelas upp på kopian.
    pub fn open_offline(&mut self, form: SqlForm) -> R<usize> {
        let cache = load_cache(&data_dir(), &form)?.ok_or("Det finns ingen offlinekopia av den här databasen.")?;
        if !offline_allowed(&cache.snapshot) {
            return Err(format!("Behörighet saknas: du får inte arbeta offline (kräver den globala behörigheten {}).", security::OFFLINE_MODE));
        }
        let queue = load_changes(&data_dir(), &form)?;
        let n = cache.snapshot.items.len();
        let target = OfflineTarget { form, name: cache.name.clone() };
        let mut snapshot = cache.snapshot.clone();
        // Andras privata objekt (äldre kopior) tas bort.
        let _ = crate::vault::prepare_loaded(&mut snapshot, &data_dir(), &target.form);
        // Kopian är en Rocket-databas: blocken i Rockets format skrivs även offline (äldre kopior saknar flaggan).
        snapshot.rocket_native_blocks = true;
        for c in &queue {
            snapshot.apply_change(&c.change);
        }
        snapshot.refresh_summaries();
        self.set_environment(cache.name.clone(), Backend::RocketSqlOffline { target, cached: Box::new(cache.snapshot) }, snapshot);
        let pending = if queue.is_empty() { String::new() } else { format!(", {} ändringar väntar på synk", queue.len()) };
        self.set_status(format!("Offline: {} (lokal kopia från {}, {n} objekt{pending}) – ändringar sparas lokalt", cache.name, short_time(&cache.saved_at)));
        Ok(n)
    }

    /// Byter en öppen Rocket-databas till offline ("Byt till offlineläge"). Sessionerna
    /// fortsätter.
    pub fn switch_to_offline(&mut self) -> R<()> {
        let Backend::RocketSql { offline: Some(target), .. } = &self.backend else {
            return Err("Bara Rocket-databaser kan användas offline.".into());
        };
        let target = target.clone();
        self.require_global(security::OFFLINE_MODE, "växla till offlineläge")?;
        if !self.snapshot.changes.is_empty() {
            return Err("Det finns ändringar som inte sparats ännu. Försök igen om en stund.".into());
        }
        save_cache(&data_dir(), &target, &self.snapshot)?;
        let cached = Box::new(self.snapshot.clone());
        self.backend = Backend::RocketSqlOffline { target, cached };
        self.set_status("Offline: arbetar med den lokala kopian – ändringar sparas lokalt och synkas när databasen nås igen");
        self.tree_changed();
        Ok(())
    }

    /// Sparar offlinekopian för en öppen databas (efter inläsning och sparade ändringar).
    pub fn save_offline_copy(&self) {
        if let Backend::RocketSql { offline: Some(target), .. } = &self.backend
            && let Err(e) = save_cache(&self.data_dir, target, &self.snapshot)
        {
            let _ = self.app.emit("status", format!("Kunde inte spara offlinekopian: {e}"));
        }
    }

    /// Offline: lägger miljöns nya ändringar i kön.
    pub fn queue_offline_changes(&mut self) {
        let Backend::RocketSqlOffline { target, cached } = &self.backend else { return };
        let changes = self.snapshot.take_changes();
        if changes.is_empty() {
            return;
        }
        let dir = self.data_dir.clone();
        let form = target.form.clone();
        let result = load_changes(&dir, &form).and_then(|mut queue| {
            // Utgångsläget är kopian med de ändringar som redan köats.
            let mut base = (**cached).clone();
            for c in &queue {
                base.apply_change(&c.change);
            }
            queue_changes(&mut queue, &base, changes);
            save_changes(&dir, &form, &queue).map(|_| queue.len())
        });
        match result {
            Ok(n) => self.set_status(format!("Offline: ändringen sparades lokalt ({n} väntar på synk)")),
            Err(e) => self.set_status(format!("Kunde inte spara offlineändringen: {e}")),
        }
    }

    /// Finns köade ändringar för databasen? Då väntar de på synkdialogen.
    pub fn prepare_sync(&mut self) {
        let Some(target) = (match &self.backend {
            Backend::RocketSql { offline: Some(t), .. } => Some(t.clone()),
            _ => None,
        }) else {
            return;
        };
        match load_changes(&self.data_dir, &target.form) {
            Ok(queue) if !queue.is_empty() => {
                let n = queue.len();
                self.offline_sync = Some(PendingSync { target, queue });
                self.set_status(format!("{n} ändringar gjordes offline – välj vilka som ska synkas till databasen"));
                let _ = self.app.emit("offline-sync", n);
            }
            Ok(_) => self.offline_sync = None,
            Err(e) => self.set_status(e),
        }
    }

    /// Synkdialogens rader, bedömda mot databasens nuvarande läge.
    pub fn sync_entries(&self) -> Option<(String, Vec<SyncEntry>)> {
        let p = self.offline_sync.as_ref()?;
        Some((p.target.name.clone(), evaluate(&self.snapshot, &p.queue)))
    }
}

fn short_time(rfc3339: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc3339).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|_| rfc3339.to_string())
}

// ---------- kommandon ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineInfo {
    pub name: String,
    pub saved_at: String,
    pub objects: usize,
    /// Användaren får arbeta offline (den globala `OfflineMode`).
    pub allowed: bool,
    /// Ändringar gjorda offline som väntar på synk.
    pub pending: usize,
}

/// Finns en offlinekopia av databasen? (för frågan när databasen inte kan nås)
#[tauri::command]
pub fn env_offline_info(form: SqlForm) -> R<Option<OfflineInfo>> {
    let pending = load_changes(&data_dir(), &form).map(|q| q.len()).unwrap_or(0);
    Ok(load_cache(&data_dir(), &form)?.map(|c| OfflineInfo {
        allowed: offline_allowed(&c.snapshot),
        objects: c.snapshot.items.len(),
        saved_at: short_time(&c.saved_at),
        name: c.name,
        pending,
    }))
}

#[tauri::command]
pub fn env_open_sql_offline(state: State<Shared>, form: SqlForm) -> R<usize> {
    let n = state.lock().open_offline(form.clone())?;
    // Nästa start försöker databasen igen (och erbjuder kopian om den inte nås). Ett sparat
    // lösenord för samma databas behålls.
    let dir = data_dir();
    let keep = crate::last_env::load(&dir)
        .and_then(|e| e.sql_form())
        .is_some_and(|(f, saved)| saved && cache_key(&f) == cache_key(&form));
    if !keep {
        crate::last_env::remember(&dir, crate::last_env::LastEnvironment::sql(&form, false));
    }
    Ok(n)
}

#[tauri::command]
pub fn env_switch_offline(state: State<Shared>) -> R<()> {
    state.lock().switch_to_offline()
}

/// Försöker återansluta till databasen. Lyckas det läses
/// miljön om från databasen och offlineläget lämnas; sessionerna fortsätter. Finns ändringar från
/// offlinetiden väntar de på synkdialogen (`offline_sync_get`). Returnerar om databasen nåddes.
#[tauri::command]
pub async fn env_reconnect(state: State<'_, Shared>) -> R<bool> {
    let (target, job) = {
        let c = state.lock();
        let Backend::RocketSqlOffline { target, .. } = &c.backend else {
            return Ok(true);
        };
        let target = target.clone();
        let t = target.form.target()?;
        let form = target.form.clone();
        let job = c.runtime.spawn(async move {
            let mut store = RocketSqlStore::connect(&t).await.map_err(|e| e.to_string())?;
            let snapshot = crate::vault::load_sql(&mut store, &form).await?;
            Ok::<_, String>((store, snapshot))
        });
        (target, job)
    };
    match job.await.map_err(|e| e.to_string())? {
        Ok((store, snapshot)) => {
            let mut c = state.lock();
            // Miljön kan ha bytts under tiden.
            if c.sql_target() != Some(&target) || !c.is_offline() {
                return Ok(true);
            }
            let n = snapshot.items.len();
            c.backend = Backend::RocketSql { store: Arc::new(tokio::sync::Mutex::new(store)), offline: Some(target.clone()) };
            c.snapshot = snapshot;
            c.reset_undo();
            c.save_offline_copy();
            c.set_status(format!("Databasen är tillgänglig igen: {} läst om ({n} objekt)", target.name));
            c.prepare_sync();
            c.tree_changed();
            Ok(true)
        }
        Err(e) => {
            state.lock().set_status(format!("Databasen kan fortfarande inte nås: {e}"));
            Ok(false)
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncView {
    pub environment: String,
    pub entries: Vec<SyncEntry>,
}

/// Synkdialogen: ändringarna från offlinetiden, nyast först, med konflikter markerade.
#[tauri::command]
pub fn offline_sync_get(state: State<Shared>) -> Option<SyncView> {
    state.lock().sync_entries().map(|(environment, entries)| SyncView { environment, entries })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResult {
    pub applied: usize,
    pub skipped: usize,
}

/// "Synka": de valda ändringarna skickas till databasen i en transaktion via de vanliga
/// procedurerna, miljön läses om och ändringsfilen tas bort. Vid fel
/// rullas allt tillbaka och ändringarna finns kvar.
#[tauri::command]
pub async fn offline_sync_apply(state: State<'_, Shared>, selected: Vec<usize>) -> R<SyncResult> {
    let (store, target, changes, skipped, job_rt) = {
        let c = state.lock();
        let p = c.offline_sync.as_ref().ok_or("Det finns inga offlineändringar att synka.")?;
        let Backend::RocketSql { store, offline: Some(t) } = &c.backend else {
            return Err("Databasen är inte ansluten.".into());
        };
        if *t != p.target {
            return Err("Ändringarna gäller en annan databas.".into());
        }
        let entries = evaluate(&c.snapshot, &p.queue);
        let (changes, skipped) = changes_to_apply(&entries, &p.queue, &selected);
        (store.clone(), t.clone(), changes, skipped, c.runtime.handle().clone())
    };
    let applied = changes.len();
    let form = target.form.clone();
    let job = job_rt.spawn(async move {
        let mut s = store.lock().await;
        if !changes.is_empty() {
            s.apply(&changes).await.map_err(|e| e.to_string())?;
        }
        crate::vault::load_sql(&mut s, &form).await
    });
    match job.await.map_err(|e| e.to_string())? {
        Ok(snapshot) => {
            let mut c = state.lock();
            if c.sql_target() == Some(&target) {
                c.snapshot = snapshot;
                c.reset_undo();
                c.save_offline_copy();
                c.tree_changed();
            }
            save_changes(&c.data_dir.clone(), &target.form, &[])?;
            c.offline_sync = None;
            c.set_status(format!("Offlineändringarna synkades till databasen ({applied} tillämpade, {skipped} hoppades över)"));
            Ok(SyncResult { applied, skipped })
        }
        Err(e) => {
            state.lock().set_status(format!("Synken misslyckades och rullades tillbaka: {e}"));
            Err(format!("Synken av offlineändringarna misslyckades och ingenting ändrades i databasen: {e}. Ändringarna finns kvar; försök igen eller avbryt."))
        }
    }
}

/// "Avbryt": ändringarna från offlinetiden kastas.
#[tauri::command]
pub fn offline_sync_discard(state: State<Shared>) -> R<usize> {
    let mut c = state.lock();
    let Some(p) = c.offline_sync.take() else { return Ok(0) };
    save_changes(&c.data_dir.clone(), &p.target.form, &[])?;
    let n = p.queue.len();
    c.set_status(format!("{n} offlineändringar kastades"));
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::{ConnectionSettings, Protocol, ids};

    fn form(db: &str) -> SqlForm {
        SqlForm { server: "SQL01".into(), port: "14333".into(), database: db.into(), auth: 1, username: "sa".into(), password: "hemligt".into(), ..Default::default() }
    }

    #[test]
    fn key_ignores_case_and_credentials() {
        let mut a = form("Rocket");
        let mut b = form("rocket");
        b.server = "sql01".into();
        b.password = "annat".into();
        assert_eq!(cache_key(&a), cache_key(&b));
        a.database = "Rocket2".into();
        assert_ne!(cache_key(&a), cache_key(&b));
        assert_eq!(cache_key(&a).len(), 16);
    }

    #[cfg(windows)]
    #[test]
    fn cache_roundtrip_is_encrypted_and_has_no_sql_password() {
        let dir = std::env::temp_dir().join(format!("remotish-offline-{}", std::process::id()));
        let mut s = Snapshot::with_rocket_roots();
        let c = s.add_connection(ids::ROOT_CONNECTIONS, "Lokalt skal", &ConnectionSettings { protocol: Protocol::LocalShell, host: "localhost".into(), ..Default::default() }).unwrap();
        let target = OfflineTarget { form: form("RocketDb"), name: "SQL01 / RocketDb".into() };
        let path = save_cache(&dir, &target, &s).unwrap();
        let raw = std::fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("Lokalt skal") && !text.contains("hemligt"), "kopian är krypterad");
        let back = load_cache(&dir, &form("ROCKETDB")).unwrap().unwrap();
        assert_eq!(back.name, "SQL01 / RocketDb");
        assert_eq!(back.snapshot.items.len(), s.items.len());
        assert!(back.snapshot.changes.is_empty());
        assert_eq!(back.snapshot.summaries.get(&c).and_then(|x| x.protocol), Some(Protocol::LocalShell));
        let json = String::from_utf8(secret::unprotect_bytes(&raw).unwrap()).unwrap();
        assert!(!json.contains("hemligt"), "SQL-lösenordet sparas aldrig");
        assert!(load_cache(&dir, &form("Annan")).unwrap().is_none());
        // Skadad fil ger ett fel, inte en panik.
        std::fs::write(&path, b"trasig").unwrap();
        assert!(load_cache(&dir, &form("RocketDb")).is_err());
        // Ändringskön: krypterad, tom lista tar bort filen.
        let mut queue = Vec::new();
        let base = s.clone();
        s.rename(c, "Hemligt namn").unwrap();
        queue_changes(&mut queue, &base, s.take_changes());
        save_changes(&dir, &form("RocketDb"), &queue).unwrap();
        let raw = std::fs::read(changes_path(&dir, &form("RocketDb"))).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("Hemligt namn"));
        assert_eq!(load_changes(&dir, &form("rocketdb")).unwrap(), queue);
        save_changes(&dir, &form("RocketDb"), &[]).unwrap();
        assert!(!changes_path(&dir, &form("RocketDb")).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn offline_right_follows_global_rights() {
        let mut s = Snapshot::with_rocket_roots();
        assert!(offline_allowed(&s), "avstängda behörigheter: allt tillåtet");
        s.security.settings.activate_permissions = true;
        assert!(!offline_allowed(&s), "aktiverade behörigheter utan tilldelning: nekat");
    }

    /// Synkdialogen: nya objekt och oförändrade poster kan synkas, borttagna i databasen kan
    /// inte (och hoppas över), ändrade i databasen markeras men kan synkas.
    #[test]
    fn sync_entries_mark_deleted_and_changed_items() {
        let mut cache = Snapshot::with_rocket_roots();
        let a = cache.add_connection(ids::ROOT_CONNECTIONS, "a", &ConnectionSettings { host: "a".into(), ..Default::default() }).unwrap();
        let b = cache.add_connection(ids::ROOT_CONNECTIONS, "b", &ConnectionSettings { host: "b".into(), ..Default::default() }).unwrap();
        let d = cache.add_connection(ids::ROOT_CONNECTIONS, "d", &ConnectionSettings { host: "d".into(), ..Default::default() }).unwrap();
        cache.take_changes();
        // Offline: byt namn på a och b, ändra d:s inställningar, skapa en ny mapp med en anslutning.
        let mut off = cache.clone();
        off.rename(a, "a2").unwrap();
        off.rename(b, "b2").unwrap();
        off.set_connection_settings(d, &ConnectionSettings { host: "d-offline".into(), ..Default::default() }).unwrap();
        let f = off.add_folder(ids::ROOT_CONNECTIONS, "Ny").unwrap();
        let n = off.add_connection(f, "ny", &ConnectionSettings { host: "ny".into(), ..Default::default() }).unwrap();
        let mut queue = Vec::new();
        queue_changes(&mut queue, &cache, off.take_changes());
        // Under tiden i databasen: b tas bort, d:s värd ändras.
        let mut server = cache.clone();
        server.delete(b).unwrap();
        server.set_connection_settings(d, &ConnectionSettings { host: "d-server".into(), ..Default::default() }).unwrap();
        server.take_changes();
        let entries = evaluate(&server, &queue);
        let status_of = |id: Uuid, dest: &str| entries.iter().filter(|e| target_item(&queue[e.index].change) == id && e.destination == dest).map(|e| e.status).collect::<Vec<_>>();
        assert!(status_of(a, "Objekt").iter().all(|s| *s == SyncStatus::Ok), "{entries:?}");
        assert!(status_of(b, "Objekt").iter().all(|s| *s == SyncStatus::Deleted));
        assert!(status_of(d, "Egenskaper").contains(&SyncStatus::Changed));
        assert!(status_of(n, "Objekt").iter().all(|s| *s == SyncStatus::Ok), "ny anslutning i ny mapp");
        assert!(entries.iter().any(|e| e.details.starts_with("b2") || e.details.starts_with('b')));
        assert!(entries.first().unwrap().index > entries.last().unwrap().index, "nyast först");
        // Alla valda: b hoppas över, resten tillämpas.
        let all: Vec<usize> = (0..queue.len()).collect();
        let (changes, skipped) = changes_to_apply(&entries, &queue, &all);
        assert_eq!(skipped, status_of(b, "Objekt").len());
        let mut result = server.clone();
        for c in &changes {
            result.apply_change(c);
        }
        assert_eq!(result.item(a).unwrap().text, "a2");
        assert!(result.item(b).is_none(), "borttaget i databasen kommer inte tillbaka");
        assert_eq!(result.connection_settings(d).unwrap().host, "d-offline");
        assert_eq!(result.item(n).unwrap().parent_id, f);
    }
}
