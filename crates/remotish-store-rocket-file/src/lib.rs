//! Rocket Remote Desktops filmiljö (`settings.json` eller `.rde`), läsning och skrivning.
//!
//! **Format** (CryptoVersion 1, fastställt genom att pröva hypoteser mot en riktig testmiljö med
//! känt lösenord; ingen kod har dekompilerats):
//!
//! ```text
//! { "Version": "8.0", "SchemeVersion": 8, "Encrypted": true, "FileType": "", "PayloadFormat": "json",
//!   "Data": base64( salt[16] | iv[16] | AES-256-CBC-PKCS7(klartext) ) }
//! nyckel = PBKDF2-HMAC-SHA256(lösenord som UTF-8, salt, 10 000 varv, 32 byte)
//! klartext = JSON: { "BaseItems": [...], "Properties": [...], "PropertiesUsage": [...], ... }
//! ```
//!
//! Varje `BaseItems`-post har samma fält som SQL-tabellen `Items`; varje `Properties`-post är
//! `{ItemId, PropertiesId, UserId, XmlData}` där `XmlData` är samma base64-data som SQL-kolumnen
//! `Data`. Vid skrivning ändras bara de poster Remotish rört; alla andra fält och listor bevaras.

use aes::Aes256;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use remotish_core::{Change, Item, NodeType, PropertyBlock, Snapshot};
use remotish_store_rocket_sql::rocket_blocks;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const ITERATIONS: u32 = 10_000;

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("kunde inte läsa eller skriva {0}: {1}")]
    Io(String, std::io::Error),
    #[error("filen är inte en Rocket-miljö: {0}")]
    Format(String),
    #[error("fel lösenord för miljön, eller filen är skadad")]
    WrongPassword,
    #[error("miljön använder krypteringsversion som inte stöds ({0})")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, FileError>;

fn derive_key(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), salt, ITERATIONS, &mut key);
    key
}

/// Dekrypterar `Data`-fältet.
pub fn decrypt(data_b64: &str, password: &str) -> Result<Vec<u8>> {
    let raw = STANDARD.decode(data_b64.trim()).map_err(|_| FileError::Format("Data är inte base64".into()))?;
    if raw.len() < 48 || (raw.len() - 32) % 16 != 0 {
        return Err(FileError::Format("oväntad längd på Data".into()));
    }
    let key = derive_key(password, &raw[..16]);
    let dec = cbc::Decryptor::<Aes256>::new_from_slices(&key, &raw[16..32]).map_err(|_| FileError::WrongPassword)?;
    let mut buf = raw[32..].to_vec();
    let n = dec.decrypt_padded::<Pkcs7>(&mut buf).map_err(|_| FileError::WrongPassword)?.len();
    buf.truncate(n);
    // Fel lösenord ger oftast fel utfyllnad; annars känns det igen på att klartexten inte är JSON.
    if !buf.iter().find(|b| !b.is_ascii_whitespace()).is_some_and(|b| *b == b'{') {
        return Err(FileError::WrongPassword);
    }
    Ok(buf)
}

/// Krypterar klartext med nytt slumpat salt och IV.
pub fn encrypt(plain: &[u8], password: &str) -> Result<String> {
    let mut salt_iv = [0u8; 32];
    getrandom::fill(&mut salt_iv).map_err(|e| FileError::Io("slumptal".into(), std::io::Error::other(e.to_string())))?;
    let key = derive_key(password, &salt_iv[..16]);
    let enc = cbc::Encryptor::<Aes256>::new_from_slices(&key, &salt_iv[16..]).expect("nyckel- och IV-längd");
    let mut buf = plain.to_vec();
    let len = buf.len();
    buf.resize(len + 16, 0);
    let ct = enc.encrypt_padded::<Pkcs7>(&mut buf, len).expect("utrymme för utfyllnad").to_vec();
    let mut out = salt_iv.to_vec();
    out.extend(ct);
    Ok(STANDARD.encode(out))
}

fn guid(v: &Value) -> Uuid {
    v.as_str().and_then(|s| Uuid::parse_str(s).ok()).unwrap_or_default()
}

fn opt_str(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

/// En öppnad filmiljö.
pub struct RocketFileStore {
    path: PathBuf,
    password: String,
    envelope: Map<String, Value>,
    payload: Map<String, Value>,
}

impl RocketFileStore {
    pub fn open(path: &Path, password: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| FileError::Io(path.display().to_string(), e))?;
        let envelope: Map<String, Value> = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| FileError::Format(e.to_string()))?;
        if envelope.get("PayloadFormat").and_then(Value::as_str).is_some_and(|f| !f.eq_ignore_ascii_case("json")) {
            return Err(FileError::Unsupported(format!("PayloadFormat {}", envelope["PayloadFormat"])));
        }
        let data = envelope.get("Data").and_then(Value::as_str).ok_or_else(|| FileError::Format("Data saknas".into()))?;
        let plain = if envelope.get("Encrypted").and_then(Value::as_bool) == Some(false) {
            data.as_bytes().to_vec()
        } else {
            decrypt(data, password)?
        };
        let payload: Map<String, Value> = serde_json::from_slice(&plain).map_err(|e| FileError::Format(e.to_string()))?;
        Ok(Self { path: path.to_path_buf(), password: password.to_string(), envelope, payload })
    }

    /// Den dekrypterade klartexten (för diagnostik).
    pub fn payload(&self) -> &Map<String, Value> {
        &self.payload
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Snapshot {
        let items: Vec<Item> = self
            .payload
            .get("BaseItems")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|b| Item {
                id: guid(&b["ItemId"]),
                parent_id: guid(&b["ParentItemId"]),
                user_id: guid(&b["UserId"]),
                node_type: NodeType::from_guid(guid(&b["NodeTypeId"])),
                text: b["Text"].as_str().unwrap_or_default().to_string(),
                description: opt_str(&b["Description"]),
                image_id: Some(guid(&b["ImageId"])).filter(|g| !g.is_nil()),
                external_id: opt_str(&b["ExternalId"]),
                private: b["Private"].as_bool().unwrap_or(false),
            })
            .collect();
        // Rocket lagrar objektets block nästlade i BaseItems[].PropertiesData (verifierat med Rockets
        // egen API); en lista på toppnivå läses också för säkerhets skull.
        let nested = self
            .payload
            .get("BaseItems")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|b| b.get("PropertiesData").and_then(Value::as_array))
            .flatten();
        let properties: Vec<PropertyBlock> = self
            .payload
            .get("Properties")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(nested)
            .map(|p| PropertyBlock {
                item_id: guid(&p["ItemId"]),
                user_id: guid(&p["UserId"]),
                role_property_id: guid(&p["PropertiesId"]),
                data: p["XmlData"].as_str().unwrap_or_default().to_string(),
            })
            .collect();
        // Användningsraderna (`PropertiesItemUsage`: ItemId, UserId, PropertiesId, UsageType) ligger på
        // samma sätt i objektets `PropertiesUsage` eller på toppnivå.
        let nested_usage = self
            .payload
            .get("BaseItems")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|b| b.get("PropertiesUsage").and_then(Value::as_array))
            .flatten();
        let usage: Vec<remotish_core::UsageRow> = self
            .payload
            .get("PropertiesUsage")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(nested_usage)
            .map(|u| remotish_core::UsageRow {
                item_id: guid(&u["ItemId"]),
                user_id: guid(&u["UserId"]),
                role_property_id: guid(&u["PropertiesId"]),
                usage: u["UsageType"].as_i64().unwrap_or(-1) as i32,
            })
            .collect();
        // Rollerna (Rockets `ItemRoles`) är objektets `RoleIds`.
        let roles: Vec<remotish_core::ItemRole> = self
            .payload
            .get("BaseItems")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|b| {
                let item_id = guid(&b["ItemId"]);
                b.get("RoleIds").and_then(Value::as_array).into_iter().flatten().map(move |r| remotish_core::ItemRole { item_id, role_id: guid(r) })
            })
            .filter(|r| !r.role_id.is_nil())
            .collect();
        let mut snapshot = Snapshot { items, properties, usage, roles, rocket_native_blocks: true, ..Default::default() };
        let ids: Vec<Uuid> = snapshot.items.iter().filter(|i| i.node_type == NodeType::Connection).map(|i| i.id).collect();
        for id in ids {
            let s = remotish_store_rocket_sql::summary::summarize(snapshot.properties_of(id));
            snapshot.summaries.insert(id, s);
        }
        remotish_store_rocket_sql::reconcile_with_rocket(&mut snapshot);
        snapshot.refresh_summaries();
        snapshot.refresh_environment_settings();
        snapshot
    }

    /// Filmiljöns användare (`User.Id`). Rocket-klienten använder den som `UserId` för personliga
    /// rader; i filmiljöer är den i praktiken nil, så personliga värden sammanfaller med de delade.
    pub fn user_id(&self) -> Uuid {
        self.payload.get("User").map(|u| guid(&u["Id"])).unwrap_or_default()
    }

    /// Lägger in, ändrar eller tar bort (`usage` = `None`) en användningsrad i objektets `PropertiesUsage`.
    fn set_usage(&mut self, item: Uuid, user: Uuid, role: Uuid, usage: Option<i32>) {
        let (item_s, user_s, role_s) = (item.to_string(), user.to_string(), role.to_string());
        let eq = |v: &Value, k: &str, x: &str| v[k].as_str().is_some_and(|s| s.eq_ignore_ascii_case(x));
        let same = |v: &Value| eq(v, "ItemId", &item_s) && eq(v, "UserId", &user_s) && eq(v, "PropertiesId", &role_s);
        self.list("PropertiesUsage").retain(|v| !same(v));
        let entry = usage.map(|u| json!({ "ItemId": item_s, "UserId": user_s, "PropertiesId": role_s, "UsageType": u }));
        match self.list("BaseItems").iter_mut().find(|b| eq(b, "ItemId", &item_s)) {
            Some(b) => {
                if !b["PropertiesUsage"].is_array() {
                    b["PropertiesUsage"] = Value::Array(Vec::new());
                }
                let list = b["PropertiesUsage"].as_array_mut().expect("lista");
                list.retain(|v| !same(v));
                if let Some(e) = entry {
                    list.push(e);
                }
            }
            None => {
                if let Some(e) = entry {
                    self.list("PropertiesUsage").push(e);
                }
            }
        }
    }

    /// Lägger till eller tar bort en roll i objektets `RoleIds` (Rockets `FileDataAccessor`
    /// `BaseItemRolesAdd`/`…Remove` ändrar listan på objektet).
    fn set_role(&mut self, item: Uuid, role: Uuid, add: bool) {
        let item_s = item.to_string();
        let Some(b) = self.list("BaseItems").iter_mut().find(|b| b["ItemId"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&item_s))) else { return };
        if !b["RoleIds"].is_array() {
            b["RoleIds"] = Value::Array(Vec::new());
        }
        let list = b["RoleIds"].as_array_mut().expect("lista");
        let same = |v: &Value| v.as_str().and_then(|s| Uuid::parse_str(s).ok()) == Some(role);
        if add {
            if !list.iter().any(same) {
                list.push(Value::String(role.to_string()));
            }
        } else {
            list.retain(|v| !same(v));
        }
    }

    fn remove_property(&mut self, item: Uuid, user: Uuid, role: Uuid) {
        let (item_s, user_s, role_s) = (item.to_string(), user.to_string(), role.to_string());
        let eq = |v: &Value, k: &str, x: &str| v[k].as_str().is_some_and(|s| s.eq_ignore_ascii_case(x));
        let same = |v: &Value| eq(v, "UserId", &user_s) && eq(v, "PropertiesId", &role_s);
        self.list("Properties").retain(|v| !(eq(v, "ItemId", &item_s) && same(v)));
        for b in self.list("BaseItems").iter_mut().filter(|b| eq(b, "ItemId", &item_s)) {
            if let Some(list) = b["PropertiesData"].as_array_mut() {
                list.retain(|v| !same(v));
            }
        }
    }

    fn list(&mut self, key: &str) -> &mut Vec<Value> {
        let v = self.payload.entry(key).or_insert_with(|| Value::Array(Vec::new()));
        if !v.is_array() {
            *v = Value::Array(Vec::new());
        }
        v.as_array_mut().expect("lista")
    }

    fn property(&self, item: Uuid, user: Uuid, role: Uuid) -> Option<String> {
        let eq = |v: &Value, k: &str, x: &Uuid| v[k].as_str().and_then(|s| Uuid::parse_str(s).ok()) == Some(*x);
        let matches = |v: &&Value| eq(v, "ItemId", &item) && eq(v, "UserId", &user) && eq(v, "PropertiesId", &role);
        let nested = self
            .payload
            .get("BaseItems")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|b| eq(b, "ItemId", &item))
            .filter_map(|b| b.get("PropertiesData").and_then(Value::as_array))
            .flatten();
        let top = self.payload.get("Properties").and_then(Value::as_array).into_iter().flatten();
        nested.chain(top).find(matches).and_then(|v| v["XmlData"].as_str().map(str::to_string))
    }

    /// Skriver ett block där Rocket lagrar det: i objektets `PropertiesData` (eller på toppnivå om
    /// objektet saknas).
    fn upsert_property(&mut self, item: Uuid, user: Uuid, role: Uuid, data: &str) {
        let (item_s, user_s, role_s) = (item.to_string(), user.to_string(), role.to_string());
        let eq = |v: &Value, k: &str, x: &str| v[k].as_str().is_some_and(|s| s.eq_ignore_ascii_case(x));
        let entry = json!({ "ItemId": item_s, "PropertiesId": role_s, "UserId": user_s, "XmlData": data });
        // Ta bort eventuell dubblett på toppnivå.
        self.list("Properties").retain(|v| !(eq(v, "ItemId", &item_s) && eq(v, "UserId", &user_s) && eq(v, "PropertiesId", &role_s)));
        let owner = self.list("BaseItems").iter_mut().find(|b| eq(b, "ItemId", &item_s));
        match owner {
            Some(b) => {
                if !b["PropertiesData"].is_array() {
                    b["PropertiesData"] = Value::Array(Vec::new());
                }
                let list = b["PropertiesData"].as_array_mut().expect("lista");
                match list.iter_mut().find(|v| eq(v, "UserId", &user_s) && eq(v, "PropertiesId", &role_s)) {
                    Some(existing) => existing["XmlData"] = Value::String(data.to_string()),
                    None => list.push(entry),
                }
            }
            None => self.list("Properties").push(entry),
        }
    }

    /// Tillämpar ändringar i minnet. Anropa [`Self::save`] för att skriva filen.
    pub fn apply(&mut self, changes: &[Change]) {
        for change in changes {
            match change {
                Change::UpsertItem(i) => {
                    let id = i.id.to_string();
                    let items = self.list("BaseItems");
                    let fields = json!({
                        "ItemId": id,
                        "ParentItemId": i.parent_id.to_string(),
                        "UserId": i.user_id.to_string(),
                        "NodeTypeId": i.node_type.guid().to_string(),
                        "Text": i.text,
                        "Description": i.description.clone().unwrap_or_default(),
                        "ExternalId": i.external_id.clone().unwrap_or_default(),
                        "ImageId": i.image_id.unwrap_or_default().to_string(),
                        "Private": i.private,
                    });
                    match items.iter_mut().find(|b| b["ItemId"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&id))) {
                        // Befintlig post: uppdatera bara de fält Remotish äger, behåll resten.
                        Some(Value::Object(existing)) => {
                            for (k, v) in fields.as_object().expect("objekt") {
                                existing.insert(k.clone(), v.clone());
                            }
                        }
                        _ => {
                            let mut obj = fields.as_object().expect("objekt").clone();
                            for (k, v) in [
                                ("ParentSort", Value::Bool(false)),
                                ("Sort", Value::Bool(false)),
                                ("Sequence", json!(0)),
                                ("PropertiesData", Value::Array(Vec::new())),
                                ("PropertiesUsage", Value::Null),
                                ("RoleIds", Value::Null),
                                ("SecurityAssignments", Value::Null),
                            ] {
                                obj.insert(k.into(), v);
                            }
                            items.push(Value::Object(obj));
                        }
                    }
                }
                Change::DeleteItem { id, .. } => {
                    let id = id.to_string();
                    let matches = |v: &Value, key: &str| v[key].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&id));
                    self.list("BaseItems").retain(|b| !matches(b, "ItemId") && !(matches(b, "ExternalId")));
                    self.list("Properties").retain(|p| !matches(p, "ItemId"));
                    self.list("PropertiesUsage").retain(|p| !matches(p, "ItemId"));
                }
                Change::UpsertProperty(p) => {
                    self.upsert_property(p.item_id, p.user_id, p.role_property_id, &p.data);
                    // Skriv även Rockets eget ConnectionProperties-block, så att Rocket visar värd och protokoll.
                    if p.role_property_id == remotish_core::settings::REMOTISH_CONNECTION_BLOCK
                        && p.user_id.is_nil()
                        && let Ok(settings) = serde_json::from_str::<remotish_core::ConnectionSettings>(&p.data)
                    {
                        let existing = self.property(p.item_id, p.user_id, rocket_blocks::CONNECTION_PROPERTIES);
                        if let Some(data) = rocket_blocks::merge_connection_properties(existing.as_deref(), &settings) {
                            self.upsert_property(p.item_id, p.user_id, rocket_blocks::CONNECTION_PROPERTIES, &data);
                        }
                    }
                }
                // Filmiljön nycklar objekt på ItemId; den följande UpsertItem skriver nya UserId.
                Change::ChangeItemUser { .. } => {}
                Change::UpsertUsage(u) => self.set_usage(u.item_id, u.user_id, u.role_property_id, Some(u.usage)),
                Change::DeleteUsage { item_id, user_id, role_property_id } => self.set_usage(*item_id, *user_id, *role_property_id, None),
                Change::DeleteProperty { item_id, user_id, role_property_id } => self.remove_property(*item_id, *user_id, *role_property_id),
                Change::AddRole(r) => self.set_role(r.item_id, r.role_id, true),
                Change::RemoveRole(r) => self.set_role(r.item_id, r.role_id, false),
                Change::DeleteProperties { item_id } => {
                    let id = item_id.to_string();
                    self.list("Properties").retain(|p| !p["ItemId"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&id)));
                    self.list("PropertiesUsage").retain(|p| !p["ItemId"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&id)));
                    for b in self.list("BaseItems").iter_mut().filter(|b| b["ItemId"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(&id))) {
                        b["PropertiesData"] = Value::Array(Vec::new());
                        b["PropertiesUsage"] = Value::Null;
                    }
                }
            }
        }
    }

    /// Skriver filen krypterad med samma lösenord. Den gamla filen sparas som `.bak`, som Rocket gör.
    pub fn save(&mut self) -> Result<()> {
        let plain = serde_json::to_vec(&self.payload).map_err(|e| FileError::Format(e.to_string()))?;
        let data = if self.envelope.get("Encrypted").and_then(Value::as_bool) == Some(false) {
            String::from_utf8(plain).map_err(|e| FileError::Format(e.to_string()))?
        } else {
            encrypt(&plain, &self.password)?
        };
        self.envelope.insert("Data".into(), Value::String(data));
        let text = serde_json::to_string(&self.envelope).map_err(|e| FileError::Format(e.to_string()))?;
        let io = |e| FileError::Io(self.path.display().to_string(), e);
        if self.path.exists() {
            let mut bak = self.path.clone().into_os_string();
            bak.push(".bak");
            std::fs::copy(&self.path, PathBuf::from(bak)).map_err(io)?;
        }
        let tmp = self.path.with_extension("remotish-tmp");
        std::fs::write(&tmp, text).map_err(io)?;
        std::fs::rename(&tmp, &self.path).map_err(io)?;
        Ok(())
    }

    /// Skapar en ny, tom filmiljö med Rockets rotmappar.
    pub fn create(path: &Path, password: &str) -> Result<Self> {
        let mut store = Self {
            path: path.to_path_buf(),
            password: password.to_string(),
            envelope: json!({"Version": "8.0", "SchemeVersion": 8, "Encrypted": true, "FileType": "", "PayloadFormat": "json", "Data": ""})
                .as_object()
                .expect("objekt")
                .clone(),
            payload: Map::new(),
        };
        let mut roots = Snapshot::with_rocket_roots();
        store.apply(&roots.take_changes());
        store.save()?;
        Ok(store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::{ConnectionSettings, Protocol, ids};

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("remotish-rfile-{name}-{}.json", Uuid::new_v4().simple()))
    }

    #[test]
    fn encrypt_decrypt_roundtrip_and_wrong_password() {
        let enc = encrypt(b"{\"BaseItems\":[]}", "hemligt").unwrap();
        assert_eq!(decrypt(&enc, "hemligt").unwrap(), b"{\"BaseItems\":[]}");
        assert!(matches!(decrypt(&enc, "fel"), Err(FileError::WrongPassword)));
        // Nytt salt och IV varje gång.
        assert_ne!(encrypt(b"{}", "x").unwrap(), encrypt(b"{}", "x").unwrap());
    }

    #[test]
    fn create_edit_save_and_reopen() {
        let path = temp("crud");
        let mut store = RocketFileStore::create(&path, "pw").unwrap();
        let mut snap = store.load();
        assert_eq!(snap.items.len(), 6);
        let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Servrar").unwrap();
        let s = ConnectionSettings { protocol: Protocol::Rdp, host: "srv01".into(), ..Default::default() };
        let c = snap.add_connection(folder, "srv01", &s).unwrap();
        let tmp = snap.add_connection(folder, "tmp", &s).unwrap();
        snap.delete(tmp).unwrap();
        store.apply(&snap.take_changes());
        store.save().unwrap();

        let reopened = RocketFileStore::open(&path, "pw").unwrap().load();
        assert_eq!(reopened.item(c).unwrap().parent_id, folder);
        assert!(reopened.item(tmp).is_none());
        assert_eq!(reopened.connection_settings(c).unwrap().host, "srv01");
        assert!(matches!(RocketFileStore::open(&path, "fel"), Err(FileError::WrongPassword)));
        let mut bak = path.clone().into_os_string();
        bak.push(".bak");
        assert!(PathBuf::from(&bak).exists(), "en .bak ska skrivas före sparning");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(PathBuf::from(bak));
    }

    /// Användningsrader skrivs i objektets `PropertiesUsage` med Rockets fältnamn och läses tillbaka;
    /// arv från mappen fungerar efter omläsning.
    #[test]
    fn usage_rows_roundtrip_in_rocket_format() {
        use remotish_core::{PropertyUsage, Section};
        let path = temp("usage");
        let mut store = RocketFileStore::create(&path, "pw").unwrap();
        assert!(store.user_id().is_nil());
        let mut snap = store.load();
        let folder = snap.add_folder(ids::ROOT_CONNECTIONS, "Mapp").unwrap();
        let f = ConnectionSettings { logon_actions: vec![(String::new(), "echo MAPP".into())], ..Default::default() };
        snap.set_connection_settings(folder, &f).unwrap();
        let c = snap.add_connection(folder, "c", &ConnectionSettings { protocol: Protocol::Ssh, host: "h".into(), ..Default::default() }).unwrap();
        let role = Section::Protocol.usage_role(Protocol::Ssh);
        snap.set_usage(c, role, Uuid::nil(), Some(PropertyUsage::Inherit)).unwrap();
        store.apply(&snap.take_changes());
        store.save().unwrap();
        let reopened = RocketFileStore::open(&path, "pw").unwrap();
        let item = reopened.payload()["BaseItems"].as_array().unwrap().iter().find(|b| b["ItemId"] == c.to_string()).unwrap().clone();
        assert_eq!(item["PropertiesUsage"][0]["UsageType"], 1);
        assert_eq!(item["PropertiesUsage"][0]["PropertiesId"], role.to_string());
        let mut back = reopened.load();
        assert_eq!(back.effective_connection(c, Uuid::nil()).unwrap().settings.logon_actions[0].1, "echo MAPP");
        back.set_usage(c, role, Uuid::nil(), None).unwrap();
        let mut st = RocketFileStore::open(&path, "pw").unwrap();
        st.apply(&back.take_changes());
        assert!(st.load().usage.is_empty());
        let _ = std::fs::remove_file(&path);
        let mut bak = path.clone().into_os_string();
        bak.push(".bak");
        let _ = std::fs::remove_file(PathBuf::from(bak));
    }

    /// En synkmapp med roll som Rockets filmiljö lagrar den: `RoleIds` på objektet och blocket i
    /// `PropertiesData`; rollen tas bort ur listan.
    #[test]
    fn roles_roundtrip_in_rocket_format() {
        use remotish_core::rocket_sync::{self, CsvSyncSettings, RocketSync, roles};
        let path = temp("roles");
        let mut store = RocketFileStore::create(&path, "pw").unwrap();
        let mut snap = store.load();
        let sync = RocketSync::Csv(CsvSyncSettings { source_file: "C:\\a.csv".into(), ..Default::default() });
        let f = rocket_sync::create_sync_folder(&mut snap, ids::ROOT_CONNECTIONS, "CSV", &sync).unwrap();
        store.apply(&snap.take_changes());
        store.save().unwrap();
        let reopened = RocketFileStore::open(&path, "pw").unwrap();
        let item = reopened.payload()["BaseItems"].as_array().unwrap().iter().find(|b| b["ItemId"] == f.to_string()).unwrap().clone();
        assert_eq!(item["RoleIds"], json!([roles::SYNC_CSV.to_string()]));
        assert_eq!(item["PropertiesData"][0]["PropertiesId"], rocket_sync::blocks::SYNC_FOLDER_CSV.to_string());
        let mut back = reopened.load();
        assert_eq!(rocket_sync::folder_sync(&back, f), Some(sync));
        back.remove_role(f, roles::SYNC_CSV).unwrap();
        let mut st = RocketFileStore::open(&path, "pw").unwrap();
        st.apply(&back.take_changes());
        let l = st.load();
        assert!(l.roles.is_empty() && rocket_sync::folder_sync(&l, f).is_none());
        assert!(l.properties.iter().all(|p| p.item_id != f), "rollens block togs bort");
        let _ = std::fs::remove_file(&path);
        let mut bak = path.into_os_string();
        bak.push(".bak");
        let _ = std::fs::remove_file(PathBuf::from(bak));
    }

    #[test]
    fn unknown_fields_are_preserved() {
        let path = temp("keep");
        let payload = json!({
            "BaseItems": [{"ItemId": ids::ROOT_CONNECTIONS.to_string(), "ParentItemId": Uuid::nil().to_string(), "UserId": Uuid::nil().to_string(),
                           "NodeTypeId": NodeType::FolderConnections.guid().to_string(), "Text": "Connections", "Sequence": 7, "RoleIds": ["x"]}],
            "Logs": [{"LogId": 1}],
            "User": {"Id": "abc"}
        });
        let data = encrypt(payload.to_string().as_bytes(), "pw").unwrap();
        std::fs::write(&path, json!({"Version":"8.0","SchemeVersion":8,"Encrypted":true,"FileType":"","PayloadFormat":"json","Data":data}).to_string()).unwrap();
        let mut store = RocketFileStore::open(&path, "pw").unwrap();
        let mut snap = store.load();
        snap.add_folder(ids::ROOT_CONNECTIONS, "Ny").unwrap();
        store.apply(&snap.take_changes());
        store.save().unwrap();
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let back: Value = serde_json::from_slice(&decrypt(raw["Data"].as_str().unwrap(), "pw").unwrap()).unwrap();
        assert_eq!(back["Logs"][0]["LogId"], 1);
        assert_eq!(back["User"]["Id"], "abc");
        assert_eq!(back["BaseItems"][0]["Sequence"], 7);
        assert_eq!(back["BaseItems"][0]["RoleIds"][0], "x");
        assert_eq!(back["BaseItems"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_file(&path);
        let mut bak = path.into_os_string();
        bak.push(".bak");
        let _ = std::fs::remove_file(PathBuf::from(bak));
    }
}
