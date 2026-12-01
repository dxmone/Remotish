//! CSV-synk (rollen `Sync_Csv`, blocket `Sync_Folder_Csv` i det lagrade synkformatet, se
//! `remotish_core::rocket_sync`):
//!
//! * **Filen** (`SyncHelper.CreateCsvSourceStructureList`): `File.ReadAllLines`; första raden är
//!   rubriker som delas med `Delimiter` (inga citattecken) och jämförs skiftlägesokänsligt med
//!   `ConnectionName`, `ConnectionDestination`, `ConnectionDescription`, `ConnectionPort`,
//!   `ConnectionProtocol`, `ConnectionUrl`, `ConnectionMACAddress`, `ConnectionIpAddress`,
//!   `ConnectionCustom1–3`, `ConnectionExternalId`, `ConnectionImageId`, `FolderName`, `ConnectionId`,
//!   `FolderId`, `RdpStartProgram`, `RdpExecutablePath` och `RdpStartFolder`. En rad med annat antal fält
//!   än rubriken hoppas över (radnumret sparas). `ConnectionProtocol` tolkas med `Enum.Parse` (fel ger
//!   -1); utan kolumnen får nya anslutningar mappens protokoll (`ConnectionProtocolForNew`,
//!   `FolderConnectionProperties.Protocol`). `ConnectionPort` med `Convert.ToInt32` (fel ignoreras).
//!   `FolderName` är en sökväg med `\` (`GetFolderObject`: undermappar skapas efter namn).
//! * **Synken** (`ConnectionSyncHelper.SyncSubObjects`/`_SyncSubObjects` med `SyncOptions`
//!   `SyncExternalId = false`, `DeleteOption` ur blocket): per mappnivå jämförs befintliga barn med
//!   källans på **namnet** (`CsvProperties.CompareField` = Name). Barn som saknas i källan tas bort,
//!   får bilden `DeletedServer`/`DeletedFolder` eller lämnas (`SyncDeleteOptions`). Funna objekt får namn,
//!   beskrivning, mål, IP, MAC, Custom1–3, port och protokoll från de kolumner som finns (bilden
//!   återställs om den var "borttagen"); nya skapas med kolumnerna. Rader utan namn hoppas över. Sist
//!   skrivs ändringsloggens "SyncSuccessful" och blocket med `LastSync` (görs av anroparen).

use crate::{Error, Result, SyncReport};
use remotish_core::rocket_sync::DeleteOption;
use crate::rocket::{SyncColumns, SyncOptions, SyncParam};
use remotish_core::{Protocol, Snapshot};
use uuid::Uuid;

/// Kolumnerna som filen har (`SyncColumns`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CsvColumns {
    pub name: bool,
    pub destination: bool,
    pub description: bool,
    pub port: bool,
    pub protocol: bool,
    pub url: bool,
    pub mac: bool,
    pub ip: bool,
    pub custom: [bool; 3],
    pub external_id: bool,
    pub image_id: bool,
    pub folder: bool,
}

/// En rad i filen (`CsvConnection`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CsvConnection {
    pub name: String,
    pub destination: String,
    pub folder: String,
    pub description: String,
    pub port: Option<i32>,
    pub external_id: String,
    pub image_id: Option<Uuid>,
    pub url: String,
    pub mac: String,
    pub ip: String,
    /// `None` = kolumnen saknas eller värdet gick inte att tolka (-1 i det lagrade formatet).
    pub protocol: Option<Protocol>,
    pub custom: [String; 3],
}

/// Den tolkade filen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CsvSource {
    pub columns: CsvColumns,
    pub rows: Vec<CsvConnection>,
    /// Radnummer (1 = första dataraden) med fel antal fält.
    pub skipped: Vec<usize>,
}

/// Tolkar filens text (`CreateCsvSourceStructureList`).
pub fn parse(text: &str, delimiter: char) -> CsvSource {
    let mut out = CsvSource::default();
    let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
    let Some(header) = lines.first() else { return out };
    let heads: Vec<&str> = header.split(delimiter).collect();
    let c = |name: &str| heads.iter().position(|h| h.eq_ignore_ascii_case(name));
    let (name, dest, desc, port, proto, url, mac, ip) = (c("ConnectionName"), c("ConnectionDestination"), c("ConnectionDescription"), c("ConnectionPort"), c("ConnectionProtocol"), c("ConnectionUrl"), c("ConnectionMACAddress"), c("ConnectionIpAddress"));
    let custom = [c("ConnectionCustom1"), c("ConnectionCustom2"), c("ConnectionCustom3")];
    let (ext, image, folder) = (c("ConnectionExternalId"), c("ConnectionImageId"), c("FolderName"));
    out.columns = CsvColumns {
        name: name.is_some(),
        destination: dest.is_some(),
        description: desc.is_some(),
        port: port.is_some(),
        protocol: proto.is_some(),
        url: url.is_some(),
        mac: mac.is_some(),
        ip: ip.is_some(),
        custom: custom.map(|c| c.is_some()),
        external_id: ext.is_some(),
        image_id: image.is_some(),
        folder: folder.is_some(),
    };
    for (n, line) in lines.iter().enumerate().skip(1) {
        let f: Vec<&str> = line.split(delimiter).collect();
        if f.len() != heads.len() {
            out.skipped.push(n);
            continue;
        }
        let get = |i: Option<usize>| i.map(|i| f[i].to_string()).unwrap_or_default();
        out.rows.push(CsvConnection {
            name: get(name),
            destination: get(dest),
            folder: get(folder),
            description: get(desc),
            port: port.and_then(|i| f[i].trim().parse().ok()),
            external_id: get(ext),
            image_id: image.and_then(|i| Uuid::parse_str(f[i].trim()).ok()),
            url: get(url),
            mac: get(mac),
            ip: get(ip),
            protocol: proto.and_then(|i| remotish_core::rocket_native::parse_protocol(f[i])),
            custom: custom.map(get),
        });
    }
    out
}

/// Läser och tolkar källfilen (`File.Exists`, annars `FileNotSpecified`).
pub fn read(path: &str, delimiter: char) -> Result<CsvSource> {
    if path.trim().is_empty() || !std::path::Path::new(path).is_file() {
        return Err(Error::InvalidSource(format!("CSV-filen finns inte: ”{path}” (FileNotSpecified)")));
    }
    let bytes = std::fs::read(path).map_err(|e| Error::Io { path: path.to_string(), source: e })?;
    // `File.ReadAllLines` läser UTF-8 (med eller utan BOM); andra byte tolkas som Latin-1.
    let text = String::from_utf8(bytes.clone()).unwrap_or_else(|_| bytes.iter().map(|b| *b as char).collect());
    Ok(parse(&text, delimiter))
}

/// `GetFolderObject`: mappvägen delas på `\` och mappar hittas på namnet.
fn place(list: &mut Vec<SyncParam>, path: &str, row: SyncParam) {
    let mut parts = path.splitn(2, '\\');
    let first = parts.next().unwrap_or_default().to_string();
    let rest = parts.next();
    let pos = match list.iter().position(|n| n.folder && n.name == first) {
        Some(p) => p,
        None => {
            list.push(SyncParam { name: first, folder: true, ..Default::default() });
            list.len() - 1
        }
    };
    match rest {
        Some(r) => place(&mut list[pos].children, r, row),
        None => list[pos].children.push(row),
    }
}

/// Protokollet för nya anslutningar utan kolumnen: mappens `FolderConnectionProperties.Protocol`.
pub fn folder_protocol(s: &Snapshot, folder: Uuid) -> Protocol {
    crate::rocket::folder_protocol(s, folder)
}

/// Raden som synkparameter (`SyncHelper.GetConnectionObject`).
fn param(row: &CsvConnection, cols: &CsvColumns) -> SyncParam {
    SyncParam {
        name: row.name.clone(),
        external_id: row.external_id.clone(),
        description: row.description.clone(),
        computer_name: row.destination.clone(),
        protocol: row.protocol,
        port: row.port,
        url: row.url.clone(),
        mac: row.mac.clone(),
        ip: row.ip.clone(),
        custom: std::array::from_fn(|i| cols.custom[i].then(|| row.custom[i].clone())),
        image_id: row.image_id,
        ..Default::default()
    }
}

/// Kör CSV-synken på mappen `folder` med källan `source` (`SyncExternalId` falskt: jämförelse på namnet).
pub fn apply_csv_sync(s: &mut Snapshot, folder: Uuid, source: &CsvSource, delete: DeleteOption) -> Result<SyncReport> {
    let mut tree: Vec<SyncParam> = Vec::new();
    for row in &source.rows {
        let p = param(row, &source.columns);
        if row.folder.is_empty() {
            tree.push(p);
        } else {
            place(&mut tree, &row.folder, p);
        }
    }
    let c = &source.columns;
    let cols = SyncColumns {
        name: c.name,
        destination: c.destination,
        description: c.description,
        port: c.port,
        protocol: c.protocol,
        url: c.url,
        mac: c.mac,
        ip: c.ip,
        custom: c.custom,
        external_id: c.external_id,
        image_id: c.image_id,
        ..Default::default()
    };
    crate::rocket::sync_sub_objects(s, folder, &tree, &cols, SyncOptions { delete, sync_external_id: false, ignore_destination: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::rocket_sync;
    use remotish_core::{ConnectionSettings, Protocol};
    use remotish_core::ids::ROOT_CONNECTIONS;

    const FILE: &str = "ConnectionName;ConnectionDestination;ConnectionDescription;ConnectionProtocol;FolderName;connectionport;ConnectionMACAddress\n\
        web01;web01.corp.local;Webbserver;RDP;;;00-11-22-33-44-55\n\
        db01;10.0.0.5;Databas;SSH;Servrar\\Databas;2222;\n\
        trasig;rad\n\
        ;utan-namn;;;;;\n\
        app01;app01;;Okänt;Servrar;;\n";

    #[test]
    fn parses_csv_source() {
        let src = parse(FILE, ';');
        assert!(src.columns.name && src.columns.port && src.columns.protocol && src.columns.folder && !src.columns.ip);
        assert_eq!(src.skipped, vec![3], "fel antal fält");
        assert_eq!(src.rows.len(), 4);
        assert_eq!((src.rows[1].protocol, src.rows[1].port, src.rows[1].folder.as_str()), (Some(Protocol::Ssh), Some(2222), "Servrar\\Databas"));
        assert_eq!(src.rows[3].protocol, None, "Enum.Parse misslyckas");
        assert_eq!(parse("", ';'), CsvSource::default());
    }

    #[test]
    fn syncs_csv_folder() {
        let mut s = Snapshot::with_rocket_roots();
        let folder = s.add_folder(ROOT_CONNECTIONS, "CSV").unwrap();
        let own = s.add_connection(folder, "egen", &ConnectionSettings::default()).unwrap();
        let src = parse(FILE, ';');
        let r = apply_csv_sync(&mut s, folder, &src, DeleteOption::Nothing).unwrap();
        assert_eq!((r.added, r.removed), (3, 0));
        assert!(s.item(own).is_some(), "Nothing behåller objekt som saknas i källan");
        let find = |s: &Snapshot, name: &str| s.items.iter().find(|i| i.text == name).cloned().unwrap();
        let db = find(&s, "db01");
        let dbs = s.connection_settings(db.id).unwrap();
        assert_eq!((dbs.host.as_str(), dbs.port, dbs.protocol), ("10.0.0.5", Some(2222), Protocol::Ssh));
        assert_eq!(s.item(s.item(db.parent_id).unwrap().parent_id).unwrap().text, "Servrar");
        assert_eq!(find(&s, "web01").description.as_deref(), Some("Webbserver"));
        assert_eq!(s.connection_settings(find(&s, "web01").id).unwrap().mac_address.as_deref(), Some("00-11-22-33-44-55"));
        assert_eq!(s.connection_settings(find(&s, "app01").id).unwrap().protocol, Protocol::Rdp, "mappens protokoll");
        // Idempotent.
        let r = apply_csv_sync(&mut s, folder, &src, DeleteOption::Delete).unwrap();
        assert_eq!((r.added, r.updated), (0, 0));
        assert_eq!(r.removed, 1, "Delete tar bort det som saknas i källan");
        assert!(s.item(own).is_none());
        // ShowIcon: bilden DeletedServer, tillbaka när raden kommer tillbaka.
        let less = parse(&FILE.replace("web01;web01.corp.local;Webbserver;RDP;;;00-11-22-33-44-55\n", ""), ';');
        apply_csv_sync(&mut s, folder, &less, DeleteOption::ShowIcon).unwrap();
        assert_eq!(find(&s, "web01").image_id, Some(rocket_sync::images::DELETED_SERVER));
        let r = apply_csv_sync(&mut s, folder, &src, DeleteOption::ShowIcon).unwrap();
        assert_eq!(find(&s, "web01").image_id, Some(rocket_sync::images::CONNECTION), "standardanslutningens bild");
        assert_eq!(r.updated, 1);
        // Ändrat mål uppdateras.
        let changed = parse(&FILE.replace("10.0.0.5", "10.0.0.6"), ';');
        let r = apply_csv_sync(&mut s, folder, &changed, DeleteOption::Delete).unwrap();
        assert_eq!(r.updated, 1);
        assert_eq!(s.connection_settings(find(&s, "db01").id).unwrap().host, "10.0.0.6");
    }

    #[test]
    fn read_reports_missing_file() {
        assert!(read("Z:\\finns\\inte.csv", ';').unwrap_err().to_string().contains("FileNotSpecified"));
        let dir = std::env::temp_dir().join(format!("remotish-csv-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.csv");
        std::fs::write(&p, "\u{feff}ConnectionName,ConnectionDestination\r\nx,y\r\n").unwrap();
        let src = read(p.to_str().unwrap(), ',').unwrap();
        assert_eq!((src.rows[0].name.as_str(), src.rows[0].destination.as_str()), ("x", "y"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
