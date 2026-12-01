//! Gemensam synkmotor för synkmappar i Rockets lagrade format (motsvarar
//! `ConnectionSyncHelper.SyncSubObjects`/`_SyncSubObjects`), som CSV- och AD-synken använder:
//!
//! * Källan är ett träd av `SyncParameter` (`Name`, `NodeTypeId` mapp/anslutning, `ExternalIdentifier`,
//!   `Description`, `ComputerName`, `Protocol`, `Port`, `Url`, `MACAddress`, `IPv4`, `Custom1–3`,
//!   `ImageId`, `Childs`).
//! * Per mappnivå jämförs befintliga barn (`BaseItemGetChilds`, lästa när nivån börjar; med
//!   `SyncOptions.IgnoreDestination` alla objekt under synkmappen, lästa en gång när synken börjar) med
//!   källans: med `SyncExternalId` `ExternalIdentifier == ExternalId`, annars `Name == Text` – utan att
//!   jämföra objekttypen (verifierat mot Rockets egen AD-synk, `rocket_ad_sync_sql`).
//!   Barn som saknas i källan (med `IgnoreDestination`: i hela källan) tas bort (`DeleteOption` Delete,
//!   mappar med innehåll), får bilden `DeletedServer`/`DeletedFolder` med innehåll (ShowIcon) eller lämnas
//!   (Nothing); med `IgnoreDestination` rörs bara objekt med `ExternalId`.
//! * Ett funnet objekt behandlas efter sin egen typ: anslutningar får de fält vars kolumn finns
//!   (`SyncColumns`) och tillbaka sin bild om den var `DeletedServer`; mappar ändras inte (namn och
//!   "borttagen"-bild står kvar, `FolderDescription` är aldrig en kolumn) men synkas rekursivt. Nya skapas
//!   med fälten; protokollet för nya kommer ur källan (`ConnectionProtocolForNew`) eller mappens
//!   `FolderConnectionProperties.Protocol`. Nya anslutningar (och återställda) får `DefaultConnectionImageId`
//!   (standardanslutningens bild, annars `ImageIds.Connection`), nya mappar `ImageIds.Folder`.

use crate::{Result, SyncReport};
use remotish_core::rocket_sync::{self, DeleteOption};
use remotish_core::{Change, ConnectionSettings, NodeType, Protocol, Snapshot};
use uuid::Uuid;

/// En nod i källan (Rockets `SyncParameter`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncParam {
    pub name: String,
    pub folder: bool,
    pub external_id: String,
    pub description: String,
    /// Målet (`ComputerName`).
    pub computer_name: String,
    pub protocol: Option<Protocol>,
    pub port: Option<i32>,
    pub url: String,
    pub mac: String,
    pub ip: String,
    /// `None` = värdet finns inte i källan (lämnas orört).
    pub custom: [Option<String>; 3],
    pub image_id: Option<Uuid>,
    pub children: Vec<SyncParam>,
}

/// Rockets `SyncColumns`: vilka fält källan har.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncColumns {
    pub name: bool,
    pub destination: bool,
    pub description: bool,
    pub port: bool,
    pub protocol: bool,
    /// `ConnectionProtocolForNew`: källans protokoll bara för nya anslutningar.
    pub protocol_for_new: bool,
    pub url: bool,
    pub mac: bool,
    pub ip: bool,
    pub custom: [bool; 3],
    pub external_id: bool,
    pub image_id: bool,
    pub folder_external_id: bool,
}

impl SyncColumns {
    /// `SyncColumns.GetADSyncColumns` (AD-synken stänger av beskrivning och mål med `NoDescription`/
    /// `NoDestination`).
    pub fn ad(no_description: bool, no_destination: bool) -> Self {
        SyncColumns {
            external_id: true,
            name: true,
            destination: !no_destination,
            description: !no_description,
            protocol_for_new: true,
            custom: [true; 3],
            folder_external_id: true,
            ..Default::default()
        }
    }
}

/// Rockets `SyncOptions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncOptions {
    pub delete: DeleteOption,
    pub sync_external_id: bool,
    pub ignore_destination: bool,
}

/// Ett befintligt objekt som synken jämför med (Rockets `IBaseItem` i listan).
#[derive(Debug, Clone)]
struct Cand {
    id: Uuid,
    text: String,
    ext: Option<String>,
}

struct Ctx<'c> {
    cols: &'c SyncColumns,
    opts: SyncOptions,
    folder_protocol: Protocol,
    root: Uuid,
    report: SyncReport,
    /// `IgnoreDestination`: alla objekt under synkmappen när synken började (`GetAllChildsFromId`, listan
    /// läses en gång och används på alla nivåer) och hela källan platt (`GetAllObjectsFromFolderList`).
    flat_items: Vec<Cand>,
    flat_source: Vec<(String, String)>,
    /// `DefaultConnectionImageId`: bilden för nya och återställda anslutningar.
    default_image: Option<Uuid>,
}

fn set_image(s: &mut Snapshot, id: Uuid, image: Option<Uuid>) {
    if let Some(item) = s.items.iter_mut().find(|i| i.id == id && i.user_id.is_nil())
        && item.image_id != image
    {
        item.image_id = image;
        let copy = item.clone();
        s.changes.push(Change::UpsertItem(copy));
    }
}

fn set_external(s: &mut Snapshot, id: Uuid, ext: &str) {
    let ext = Some(ext.to_string()).filter(|e| !e.is_empty());
    if let Some(item) = s.items.iter_mut().find(|i| i.id == id && i.user_id.is_nil())
        && item.external_id != ext
        && ext.is_some()
    {
        item.external_id = ext;
        let copy = item.clone();
        s.changes.push(Change::UpsertItem(copy));
    }
}

fn opt(v: &str) -> Option<String> {
    Some(v.to_string()).filter(|v| !v.is_empty())
}

/// Protokollet för nya anslutningar utan kolumnen: mappens `FolderConnectionProperties.Protocol`.
pub fn folder_protocol(s: &Snapshot, folder: Uuid) -> Protocol {
    rocket_sync::folder_block(s, folder, remotish_core::properties::blocks::FOLDER_CONNECTION)
        .and_then(remotish_core::rocket_native::decode)
        .and_then(|m| remotish_core::rocket_native::text(&m, "Protocol"))
        .and_then(|p| remotish_core::rocket_native::parse_protocol(&p))
        .unwrap_or(Protocol::Rdp)
}

fn apply_fields(s: &mut Snapshot, ctx: &Ctx<'_>, id: Uuid, p: &SyncParam, new: bool) -> Result<bool> {
    let cols = ctx.cols;
    let mut settings = s.connection_settings(id).unwrap_or_default();
    let before = settings.clone();
    let (host, port) = remotish_core::rocket_native::split_destination(&p.computer_name);
    if cols.destination {
        settings.host = host;
        if port.is_some() {
            settings.port = port;
        }
    }
    if cols.mac {
        settings.mac_address = opt(&p.mac);
    }
    if cols.ip {
        settings.ip_address = opt(&p.ip);
    }
    for (i, slot) in [&mut settings.custom1, &mut settings.custom2, &mut settings.custom3].into_iter().enumerate() {
        if cols.custom[i]
            && let Some(v) = &p.custom[i]
        {
            *slot = opt(v);
        }
    }
    if cols.url {
        settings.url = opt(&p.url);
    }
    match p.protocol {
        Some(proto) if cols.protocol || (cols.protocol_for_new && new) => settings.protocol = proto,
        _ if new => settings.protocol = ctx.folder_protocol,
        _ => {}
    }
    if cols.port
        && let Some(port) = p.port.and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0)
    {
        settings.port = Some(port);
    }
    if settings == before {
        return Ok(false);
    }
    s.set_connection_settings(id, &settings)?;
    Ok(true)
}

/// Alla objekt under `root` i Rockets ordning (`GetAllChildsFromId`: barnen, och för mappar deras innehåll
/// direkt efter mappen).
fn descendants(s: &Snapshot, root: Uuid) -> Vec<Uuid> {
    fn walk(s: &Snapshot, parent: Uuid, out: &mut Vec<Uuid>) {
        let children: Vec<(Uuid, bool)> = s.items.iter().filter(|i| i.parent_id == parent && i.user_id.is_nil() && i.id != parent).map(|i| (i.id, i.node_type.is_folder())).collect();
        for (id, folder) in children {
            if !out.contains(&id) {
                out.push(id);
                if folder {
                    walk(s, id, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(s, root, &mut out);
    out
}

fn cands(s: &Snapshot, ids: impl IntoIterator<Item = Uuid>) -> Vec<Cand> {
    ids.into_iter()
        .filter_map(|id| s.items.iter().find(|i| i.id == id && i.user_id.is_nil()))
        .map(|i| Cand { id: i.id, text: i.text.clone(), ext: i.external_id.clone() })
        .collect()
}

/// Rockets jämförelse (lambdorna i `_SyncSubObjects`): med `SyncExternalId` `ExternalIdentifier ==
/// ExternalId` (C#-strängar: ett objekt utan `ExternalId` – `null` – är aldrig lika med källans text),
/// annars `Name == Text`. Objekttypen jämförs inte.
fn matches(ctx: &Ctx<'_>, name: &str, ext: &str, c: &Cand) -> bool {
    if ctx.opts.sync_external_id { c.ext.as_deref() == Some(ext) } else { c.text == name }
}

/// `ShowIcon`: objektet – och för en mapp allt under den – får bilden "borttagen".
fn mark_deleted(s: &mut Snapshot, id: Uuid) -> bool {
    let mut ids = vec![id];
    if s.item(id).is_some_and(|i| i.node_type.is_folder()) {
        ids.extend(descendants(s, id));
    }
    let mut changed = false;
    for id in ids {
        let Some(folder) = s.item(id).map(|i| i.node_type.is_folder()) else { continue };
        let image = rocket_sync::deleted_image(folder);
        if s.item(id).and_then(|i| i.image_id) != Some(image) {
            set_image(s, id, Some(image));
            changed = true;
        }
    }
    changed
}

/// En nivå av Rockets `_SyncSubObjects`.
///
/// * Listan att jämföra med läses när nivån börjar (`BaseItemGetChilds`), eller med `IgnoreDestination`
///   en gång för hela synken (allt under synkmappen); objekt som synken skapar under tiden finns inte i
///   den, så två källobjekt med samma nyckel blir två objekt.
/// * Objekt som inte finns i källan (med `IgnoreDestination`: i hela källan, och bara de med `ExternalId`)
///   tas bort med innehåll, får bilden "borttagen" med innehåll, eller lämnas.
/// * Ett funnet objekt behandlas efter **sin** typ: en mapp ändras inte (`FolderDescription` är aldrig
///   en kolumn i AD/CSV, så namnet byts inte och bilden "borttagen" återställs inte) men synkas
///   rekursivt med källobjektets barn; en anslutning får namn/beskrivning (och tillbaka sin bild) och
///   fälten.
fn sync_level(s: &mut Snapshot, ctx: &mut Ctx<'_>, parent: Uuid, desired: &[SyncParam]) -> Result<()> {
    let ignore = ctx.opts.ignore_destination;
    let list: Vec<Cand> = if ignore {
        ctx.flat_items.clone()
    } else {
        let ids: Vec<Uuid> = s.items.iter().filter(|i| i.parent_id == parent && i.user_id.is_nil()).map(|i| i.id).collect();
        cands(s, ids)
    };
    // Med IgnoreDestination är listan och källan desamma på varje nivå: det räcker att jämföra en gång.
    if !ignore || parent == ctx.root {
        let sources: Vec<(String, String)> = if ignore { ctx.flat_source.clone() } else { desired.iter().map(|p| (p.name.clone(), p.external_id.clone())).collect() };
        for c in &list {
            if sources.iter().any(|(n, e)| matches(ctx, n, e, c)) {
                continue;
            }
            if ignore && c.ext.as_deref().unwrap_or("").is_empty() {
                continue;
            }
            match ctx.opts.delete {
                DeleteOption::Delete => {
                    if s.item(c.id).is_some() {
                        s.delete(c.id)?;
                        ctx.report.removed += 1;
                    }
                }
                DeleteOption::ShowIcon => {
                    if mark_deleted(s, c.id) {
                        ctx.report.updated += 1;
                    }
                }
                DeleteOption::Nothing => {}
            }
        }
    }
    for p in desired {
        if p.name.is_empty() {
            continue;
        }
        let found = list.iter().find(|c| matches(ctx, &p.name, &p.external_id, c)).and_then(|c| s.item(c.id)).map(|i| (i.id, i.node_type.is_folder(), i.text.clone(), i.image_id, i.description.clone()));
        match found {
            Some((id, true, ..)) => sync_level(s, ctx, id, &p.children)?,
            Some((id, false, text, image, desc)) => {
                let mut changed = false;
                let name_differs = ctx.cols.name && text != p.name;
                let desc_differs = ctx.cols.description && desc.as_deref().unwrap_or("") != p.description;
                let deleted = image == Some(rocket_sync::images::DELETED_SERVER);
                if name_differs || desc_differs {
                    if name_differs {
                        s.rename(id, &p.name)?;
                    }
                    if desc_differs {
                        s.set_description(id, opt(&p.description))?;
                    }
                    let mut img = if deleted { ctx.default_image } else { image };
                    if ctx.cols.image_id
                        && let Some(i) = p.image_id
                    {
                        img = Some(i);
                    }
                    if img != image {
                        set_image(s, id, img);
                    }
                    changed = true;
                } else if deleted {
                    set_image(s, id, p.image_id.filter(|_| ctx.cols.image_id).or(ctx.default_image));
                    changed = true;
                }
                if apply_fields(s, ctx, id, p, false)? {
                    changed = true;
                }
                if changed {
                    ctx.report.updated += 1;
                }
            }
            None if p.folder => {
                let id = s.add_folder(parent, &p.name)?;
                set_image(s, id, Some(rocket_sync::images::FOLDER));
                if ctx.cols.folder_external_id {
                    set_external(s, id, &p.external_id);
                }
                sync_level(s, ctx, id, &p.children)?;
            }
            None => {
                let id = s.add_connection(parent, &p.name, &ConnectionSettings::default())?;
                apply_fields(s, ctx, id, p, true)?;
                if ctx.cols.description {
                    s.set_description(id, opt(&p.description))?;
                }
                if ctx.cols.external_id {
                    set_external(s, id, &p.external_id);
                }
                set_image(s, id, p.image_id.filter(|_| ctx.cols.image_id).or(ctx.default_image));
                ctx.report.added += 1;
            }
        }
    }
    Ok(())
}

/// Rockets `DefaultConnectionImageId` (`SyncSubObjects`): bilden på standardanslutningen
/// (`GlobalIds.ID_DEFAULT_CONNECTION`) om miljön har en rad för den, annars `ImageIds.Connection`. Nya mappar får
/// `ImageIds.Folder`.
pub fn default_connection_image(s: &Snapshot) -> Option<Uuid> {
    match s.items.iter().find(|i| i.id == rocket_sync::images::DEFAULT_CONNECTION_ITEM && i.user_id.is_nil()) {
        Some(i) => i.image_id,
        None => Some(rocket_sync::images::CONNECTION),
    }
}

fn flatten(params: &[SyncParam], out: &mut Vec<(String, String)>) {
    for p in params {
        out.push((p.name.clone(), p.external_id.clone()));
        flatten(&p.children, out);
    }
}

/// Kör Rockets `SyncSubObjects` på synkmappen `folder` med källan `params`.
pub fn sync_sub_objects(s: &mut Snapshot, folder: Uuid, params: &[SyncParam], cols: &SyncColumns, opts: SyncOptions) -> Result<SyncReport> {
    match s.item(folder) {
        Some(f) if f.node_type == NodeType::FolderConnections => {}
        Some(_) => return Err(remotish_core::Error::Invalid("synkmålet är ingen anslutningsmapp".into()).into()),
        None => return Err(remotish_core::Error::Invalid("synkmappen finns inte".into()).into()),
    }
    let (mut flat_items, mut flat_source) = (Vec::new(), Vec::new());
    if opts.ignore_destination {
        flat_items = cands(s, descendants(s, folder));
        flatten(params, &mut flat_source);
    }
    let mut ctx = Ctx { cols, opts, folder_protocol: folder_protocol(s, folder), root: folder, report: SyncReport::default(), flat_items, flat_source, default_image: default_connection_image(s) };
    sync_level(s, &mut ctx, folder, params)?;
    Ok(ctx.report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::ids::ROOT_CONNECTIONS;

    fn pc(name: &str, ext: &str, host: &str) -> SyncParam {
        SyncParam { name: name.into(), external_id: ext.into(), computer_name: host.into(), protocol: Some(Protocol::Ssh), ..Default::default() }
    }

    /// Med `SyncExternalId` (AD) matchas på `ExternalId`: ett omdöpt objekt i källan byter namn, protokollet
    /// sätts bara på nya (`ConnectionProtocolForNew`) och `NoDestination` lämnar målet orört.
    #[test]
    fn external_id_matching() {
        let mut s = Snapshot::with_rocket_roots();
        let f = s.add_folder(ROOT_CONNECTIONS, "AD").unwrap();
        let cols = SyncColumns::ad(false, false);
        let opts = SyncOptions { delete: DeleteOption::Delete, sync_external_id: true, ignore_destination: false };
        let ou = SyncParam { name: "Servrar".into(), folder: true, external_id: "1234".into(), children: vec![pc("SRV1", "11", "srv1.x")], ..Default::default() };
        let r = sync_sub_objects(&mut s, f, &[ou.clone(), pc("PC1", "21", "pc1.x")], &cols, opts).unwrap();
        assert_eq!((r.added, r.removed), (2, 0));
        let find = |s: &Snapshot, n: &str| s.items.iter().find(|i| i.text == n).cloned().unwrap();
        assert_eq!(find(&s, "Servrar").external_id.as_deref(), Some("1234"));
        let pc1 = find(&s, "PC1");
        assert_eq!((pc1.external_id.as_deref(), s.connection_settings(pc1.id).unwrap().protocol), (Some("21"), Protocol::Ssh));
        let mut changed = s.connection_settings(pc1.id).unwrap();
        changed.protocol = Protocol::Rdp;
        s.set_connection_settings(pc1.id, &changed).unwrap();
        let r = sync_sub_objects(&mut s, f, &[ou.clone(), pc("PC1-ny", "21", "pc1.x")], &cols, opts).unwrap();
        assert_eq!((r.added, r.updated, r.removed), (0, 1, 0));
        assert_eq!(s.item(pc1.id).unwrap().text, "PC1-ny", "samma ExternalId, nytt namn");
        assert_eq!(s.connection_settings(pc1.id).unwrap().protocol, Protocol::Rdp, "protokollet bara för nya");
        let nodest = SyncColumns::ad(true, true);
        sync_sub_objects(&mut s, f, &[ou.clone(), pc("PC1-ny", "21", "annan.x")], &nodest, opts).unwrap();
        assert_eq!(s.connection_settings(pc1.id).unwrap().host, "pc1.x", "NoDestination");
        let r = sync_sub_objects(&mut s, f, &[ou], &cols, opts).unwrap();
        assert_eq!(r.removed, 1);
        assert!(s.item(pc1.id).is_none());
    }

    /// `_SyncSubObjects` (verifierat mot Rockets egen AD-synk): ett funnet objekt behandlas efter
    /// sin egen typ – en mapp döps inte om och behåller bilden "borttagen" – och `ShowIcon` märker en mapp
    /// med allt innehåll. Två källobjekt med samma nyckel blir två objekt (listan läses när nivån börjar).
    #[test]
    fn found_objects_handled_by_own_type() {
        let mut s = Snapshot::with_rocket_roots();
        let f = s.add_folder(ROOT_CONNECTIONS, "AD").unwrap();
        let cols = SyncColumns::ad(false, false);
        let mut opts = SyncOptions { delete: DeleteOption::ShowIcon, sync_external_id: true, ignore_destination: false };
        let ou = |name: &str, children: Vec<SyncParam>| SyncParam { name: name.into(), folder: true, external_id: "99".into(), children, ..Default::default() };
        sync_sub_objects(&mut s, f, &[ou("Servrar", vec![pc("SRV1", "11", "srv1.x")])], &cols, opts).unwrap();
        let folder = s.items.iter().find(|i| i.text == "Servrar").unwrap().id;
        let srv1 = s.items.iter().find(|i| i.text == "SRV1").unwrap().id;
        sync_sub_objects(&mut s, f, &[], &cols, opts).unwrap();
        assert_eq!(s.item(folder).unwrap().image_id, Some(rocket_sync::images::DELETED_FOLDER));
        assert_eq!(s.item(srv1).unwrap().image_id, Some(rocket_sync::images::DELETED_SERVER), "innehållet märks också");
        sync_sub_objects(&mut s, f, &[ou("Servrar nytt", vec![pc("SRV1", "11", "srv1.x")])], &cols, opts).unwrap();
        let it = s.item(folder).unwrap();
        assert_eq!((it.text.as_str(), it.image_id), ("Servrar", Some(rocket_sync::images::DELETED_FOLDER)), "mappen ändras inte");
        assert_eq!(s.item(srv1).unwrap().image_id, Some(rocket_sync::images::CONNECTION), "anslutningen får tillbaka standardanslutningens bild");
        // Samma ExternalId på en anslutning i källan och en mapp i trädet: typen jämförs inte.
        sync_sub_objects(&mut s, f, &[pc("Servrar", "99", "x")], &cols, opts).unwrap();
        assert!(s.items.iter().filter(|i| i.text == "Servrar").count() == 1 && s.item(srv1).unwrap().image_id == Some(rocket_sync::images::DELETED_SERVER));
        opts.delete = DeleteOption::Delete;
        let g = s.add_folder(ROOT_CONNECTIONS, "Grupp").unwrap();
        sync_sub_objects(&mut s, g, &[pc("A", "1", "a"), pc("A2", "1", "a")], &cols, opts).unwrap();
        assert_eq!(s.items.iter().filter(|i| i.parent_id == g).count(), 2, "två källobjekt med samma ExternalId");
    }

    /// `IgnoreDestination`: objekt med samma `ExternalId` hittas var som helst under synkmappen och flyttas
    /// inte; objekt utan `ExternalId` lämnas.
    #[test]
    fn ignore_destination() {
        let mut s = Snapshot::with_rocket_roots();
        let f = s.add_folder(ROOT_CONNECTIONS, "AD").unwrap();
        let own = s.add_folder(f, "Egen").unwrap();
        let c = s.add_connection(own, "PC1", &ConnectionSettings::default()).unwrap();
        crate::engine::set_external_id(&mut s, c, "21").unwrap();
        let manual = s.add_connection(f, "manuell", &ConnectionSettings::default()).unwrap();
        let opts = SyncOptions { delete: DeleteOption::Delete, sync_external_id: true, ignore_destination: true };
        let r = sync_sub_objects(&mut s, f, &[pc("PC1", "21", "pc1.x")], &SyncColumns::ad(false, false), opts).unwrap();
        assert_eq!((r.added, r.removed), (0, 0));
        assert_eq!(s.item(c).unwrap().parent_id, own, "ligger kvar där användaren lagt den");
        assert!(s.item(manual).is_some(), "utan ExternalId rörs objektet inte");
        assert_eq!(s.connection_settings(c).unwrap().host, "pc1.x");
        // Jämförelsen sker mot hela källan: ett objekt som finns djupare i källan tas inte bort.
        let ou = SyncParam { name: "OU".into(), folder: true, external_id: "5".into(), children: vec![pc("PC1", "21", "pc1.x")], ..Default::default() };
        let r = sync_sub_objects(&mut s, f, &[ou], &SyncColumns::ad(false, false), opts).unwrap();
        assert_eq!(r.removed, 0);
        assert_eq!(s.item(c).unwrap().parent_id, own);
    }
}
