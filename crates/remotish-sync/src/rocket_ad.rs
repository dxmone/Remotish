//! AD-synk för synkmappar i Rockets lagrade format (motsvarar `SyncHelper.SyncAD` och
//! `CreateADSourceStructureList_*`; uppräkningarnas värden som i det lagrade formatet):
//!
//! * **Katalogen** (`GetDirProviderForOU`/`GetDirProviderForDomain`, `CommonHelper.Directory.DirProvider`
//!   = `System.DirectoryServices.Protocols.LdapConnection`): domänen ur DN:ets `DC=`-delar (`:636` med
//!   `UseSsl`), med inloggningsuppgiften (`CredentialsId`; `AlwaysPromptForPassword` → lösenordet som
//!   frågades) eller – utan uppgift – den inloggades Windows-identitet. Remotish gör samma bindning med
//!   Windows LDAP-klient (`wldap32`, Negotiate), se [`connect`].
//! * **`SyncType`** (`ADSyncType`): OU 0 – `SingleOU` → `_OU`, annars `_MultipleOU` (OU:erna skilda med
//!   `||`); Group 1 → `_Groups` (gruppernas DN på var sin rad); Query 2 → **ingen sökning**: källan
//!   blir tom (som i version 20.0.9061.1), så synken tar bort/markerar mappens objekt enligt `DeleteOption`.
//! * **`_OU`**: OU:n hoppas över om den står i `ExcludeOU` (exakt lika, `||`). Underliggande OU:er/
//!   containrar (`(|(objectClass=organizationalUnit)(objectClass=Container)(objectClass=builtInDomain))`,
//!   en nivå) blir mappar (namn, beskrivning, `ExternalId` = `objectGuid` som decimala byte i följd)
//!   **bara med `IncludeStructure`** och om de inte är undantagna; med `FlatSync` hamnar deras innehåll
//!   direkt i listan. Datorerna (`objectCategory=computer`, en nivå) filtreras på `SyncDeactivatedObjects`
//!   (`userAccountControl & 2`) och `SyncOnlyOSType` (Servers: `operatingSystem` innehåller "server",
//!   Clients: inte), och blir anslutningar med `NameMapping` (NameName: namn/namn, NameFQDN: namn/
//!   dNSHostName, FQDNFQDN: dNSHostName/dNSHostName, NameDescName och NameDescFQDN: "namn (beskrivning)"/
//!   dNSHostName – båda med dNSHostName i 20.0.9061.1), beskrivning, `Custom1–3` = attributen som angetts,
//!   protokollet ur blocket och `ExternalId` = `objectSid` som decimala byte.
//! * **`_MultipleOU`**: varje OU slås upp (bas); med `CreateRootNode` blir den en mapp med sitt innehåll,
//!   annars hamnar innehållet direkt i synkmappen.
//! * **`_Groups`**: gruppen slås upp (`cn=<första CN>`, bas, `member`); saknas den avbryts synken. Varje
//!   medlem slås upp på sitt DN och blir en anslutning (samma filter, namn och `ExternalId` som ovan),
//!   utan mappar; en medlem i flera grupper kommer med en gång.
//! * **`ExternalId`** är byten i `objectSid`/`objectGuid` som decimaltal i följd – men som .NET lämnar
//!   dem: ett värde som är giltig UTF-8 blir först en sträng, och den låga byten tas av varje
//!   tecken (se [`dotnet_bytes`]). Verifierat mot Rockets egen synk mot Samba (`rocket_ad_sync_sql`).
//! * **Synken** (`SyncSubObjects`, se [`crate::rocket`]) med `SyncExternalId`, `SyncColumns.GetADSyncColumns`
//!   (`NoDescription`/`NoDestination` stänger av beskrivning/mål) och `DeleteOption`/`IgnoreDestination`.

use crate::rocket::{SyncColumns, SyncOptions, SyncParam};
use crate::{Error, Result, SyncReport};
use remotish_core::rocket_sync::{AdSyncSettings, ad_domain};
use remotish_core::{NodeType, Snapshot};
use uuid::Uuid;

/// `SearchScope` i `System.DirectoryServices.Protocols`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Base = 0,
    OneLevel = 1,
    Subtree = 2,
}

/// En post i svaret.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub dn: String,
    /// Attributen (namnen som servern skickade dem) med värdena som byte.
    pub attrs: Vec<(String, Vec<Vec<u8>>)>,
}

impl Entry {
    fn values(&self, attr: &str) -> Option<&Vec<Vec<u8>>> {
        self.attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(attr)).map(|(_, v)| v)
    }

    /// `GetStringFromResponse`: första värdet som text (tomt om attributet saknas). .NET:s
    /// `DirectoryAttribute[i]` ger en sträng när värdet är giltig UTF-8, annars `byte[]`, vars
    /// `ToString()` är "System.Byte[]".
    pub fn text(&self, attr: &str) -> String {
        self.values(attr).and_then(|v| v.first()).map(|b| dotnet_text(b)).unwrap_or_default()
    }

    /// `GetStringCollectionFromResponse`.
    pub fn texts(&self, attr: &str) -> Vec<String> {
        self.values(attr).map(|v| v.iter().map(|b| dotnet_text(b)).collect()).unwrap_or_default()
    }

    /// `GetByteArrayFromResponse` + byte för byte med `Byte.ToString()` (decimalt, utan avgränsare) –
    /// AD-synkens `ExternalId` för både OU:er (`objectGuid`) och datorer, även gruppmedlemmar
    /// (`GetByteArrayAsStringFromResponse("objectSid")`, samma kod). Se [`dotnet_bytes`].
    pub fn bytes_decimal(&self, attr: &str) -> String {
        self.values(attr).and_then(|v| v.first()).map(|b| dotnet_bytes(b).iter().map(|x| x.to_string()).collect()).unwrap_or_default()
    }

    /// `GetInt32FromResponse`.
    pub fn int(&self, attr: &str) -> i64 {
        self.text(attr).trim().parse().unwrap_or(0)
    }
}

/// Värdet som .NET:s `DirectoryAttribute[i]` lämnar det (`System.DirectoryServices.Protocols`): strikt
/// UTF-8-avkodat till en sträng om det går, annars byten.
fn dotnet_value(b: &[u8]) -> std::result::Result<&str, &[u8]> {
    std::str::from_utf8(b).map_err(|_| b)
}

fn dotnet_text(b: &[u8]) -> String {
    match dotnet_value(b) {
        Ok(s) => s.to_string(),
        Err(_) => "System.Byte[]".to_string(),
    }
}

/// Rockets `DirProvider.GetByteArrayFromResponse`: är värdet giltig UTF-8 har .NET redan gjort det till
/// en sträng, och `(byte)c` tas då för varje UTF-16-tecken – flerbytetecken krymper till sin låga
/// byte (`C3 A4` "ä" → `E4`). Annars byten som de är. Verifierat mot Rockets egen synk med en domän vars
/// SID är giltig UTF-8 (`rocket_ad_sync_sql`).
pub fn dotnet_bytes(b: &[u8]) -> Vec<u8> {
    match dotnet_value(b) {
        Ok(s) => s.encode_utf16().map(|c| c as u8).collect(),
        Err(b) => b.to_vec(),
    }
}

/// En katalog att söka i (Rockets `DirProvider`).
pub trait Directory {
    fn search(&mut self, base: &str, scope: Scope, filter: &str, attrs: &[&str]) -> Result<Vec<Entry>>;
}

/// Inloggningen mot katalogen: `None` = den inloggades Windows-identitet. `user` är namnet som i Rockets
/// inloggningsuppgift (`namn`, `domän\namn` eller `namn@domän`); `domain` (tomt i Rocket) går före
/// servern som domän för ett namn utan domän. Se [`Credential::identity`].
#[derive(Clone, Default)]
pub struct Credential {
    pub user: String,
    pub domain: String,
    pub password: String,
}

impl Credential {
    /// Namn och domän som `DirProvider.initProvider` (`DomainUserHelper`): `namn@domän` och
    /// `domän\namn` delas vid första `@`/`\`; utan domän i namnet blir domänen servern som synken
    /// ansluter till (`ldapServer`, t.ex. `corp.local` eller `corp.local:636`).
    pub fn identity(&self, server: &str) -> (String, String) {
        let (user, domain) = if let Some((u, d)) = self.user.split_once('@') {
            (u, d)
        } else if let Some((d, u)) = self.user.split_once('\\') {
            (u, d)
        } else {
            (self.user.as_str(), "")
        };
        let domain = if !domain.is_empty() {
            domain
        } else if !self.domain.is_empty() {
            &self.domain
        } else {
            server
        };
        (user.to_string(), domain.to_string())
    }
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Credential({}\\{}, ***)", self.domain, self.user)
    }
}

const OU_FILTER: &str = "(|(objectClass=organizationalUnit)(objectClass=Container)(objectClass=builtInDomain))";
const OU_ATTRS: [&str; 5] = ["Name", "distinguishedName", "objectsid", "objectGuid", "Description"];

/// `OUInExcludes`: exakt lika med en av de undantagna (`||`).
pub fn ou_in_excludes(ou: &str, excludes: &str) -> bool {
    excludes.split("||").any(|e| e == ou)
}

/// `DirectoryHelper.GetFirstCNFromOU`: värdet i första `CN=`-delen.
pub fn first_cn(dn: &str) -> String {
    dn.split(',').find_map(|p| {
        let p = p.trim();
        p.get(..3).filter(|h| h.eq_ignore_ascii_case("cn=")).map(|_| p[3..].to_string())
    }).unwrap_or_default()
}

/// `GetComputerSearchFieldsList`.
pub fn computer_fields(s: &AdSyncSettings) -> Vec<String> {
    let mut v: Vec<String> = ["Name", "dNSHostName", "objectSid", "objectGuid", "Description", "userAccountControl", "operatingSystem"].iter().map(|x| x.to_string()).collect();
    v.extend(s.custom.iter().filter(|c| !c.is_empty()).cloned());
    v
}

/// Datorn som anslutning, eller `None` om filtren (`SyncDeactivatedObjects`, `SyncOnlyOSType`) utesluter den.
pub fn computer_param(e: &Entry, s: &AdSyncSettings) -> Option<SyncParam> {
    if !s.sync_deactivated_objects && e.int("userAccountControl") & 2 > 0 {
        return None;
    }
    let os = e.text("operatingSystem").to_lowercase();
    match s.sync_only_os_type {
        1 if !os.contains("server") => return None,
        2 if os.contains("server") => return None,
        _ => {}
    }
    let description = e.text("Description");
    let name = e.text("Name");
    let dns = e.text("dNSHostName");
    let with_desc = |n: &str| if description.is_empty() { n.to_string() } else { format!("{n} ({description})") };
    let (name, computer) = match s.name_mapping {
        0 => (name.clone(), name),
        1 => (name, dns),
        2 => (dns.clone(), dns),
        _ => (with_desc(&name), dns),
    };
    // `SyncParameter.Custom1–3` är "" utan attribut, och AD-kolumnerna har Custom1–3: synken tömmer då
    // anslutningens Custom-fält.
    let custom = std::array::from_fn(|i| Some(if s.custom[i].is_empty() { String::new() } else { e.text(&s.custom[i]) }));
    Some(SyncParam { name, computer_name: computer, description, external_id: e.bytes_decimal("objectSid"), protocol: Some(s.protocol), custom, ..Default::default() })
}

fn folder_param(e: &Entry) -> SyncParam {
    SyncParam { name: e.text("Name"), description: e.text("Description"), folder: true, external_id: e.bytes_decimal("objectGuid"), ..Default::default() }
}

type Open<'a> = dyn FnMut(&str) -> Result<Box<dyn Directory>> + 'a;

/// `CreateADSourceStructureList_OU` för `s.ou` (en OU).
pub fn source_ou(open: &mut Open<'_>, s: &AdSyncSettings, out: &mut Vec<SyncParam>) -> Result<()> {
    let mut dir = open(&ad_domain(&s.ou, s.use_ssl))?;
    source_ou_with(dir.as_mut(), open, s, out)
}

fn source_ou_with(dir: &mut dyn Directory, open: &mut Open<'_>, s: &AdSyncSettings, out: &mut Vec<SyncParam>) -> Result<()> {
    if ou_in_excludes(&s.ou, &s.exclude_ou) {
        return Ok(());
    }
    for e in dir.search(&s.ou, Scope::OneLevel, OU_FILTER, &OU_ATTRS)? {
        let mut folder = folder_param(&e);
        let dn = e.text("distinguishedName");
        if !s.include_structure || ou_in_excludes(&dn, &s.exclude_ou) {
            continue;
        }
        let sub = AdSyncSettings { ou: dn, ..s.clone() };
        if s.flat_sync {
            source_ou(open, &sub, out)?;
        } else {
            source_ou(open, &sub, &mut folder.children)?;
            out.push(folder);
        }
    }
    let fields = computer_fields(s);
    let attrs: Vec<&str> = fields.iter().map(String::as_str).collect();
    for e in dir.search(&s.ou, Scope::OneLevel, "objectCategory=computer", &attrs)? {
        if let Some(p) = computer_param(&e, s) {
            out.push(p);
        }
    }
    Ok(())
}

/// `CreateADSourceStructureList_MultipleOU`. En OU som inte finns ger fel (`ExecuteSearch` kastar
/// `DirectoryOperationException` och hela synken avbryts); en post som inte är en OU/container hoppas över.
pub fn source_multiple_ou(open: &mut Open<'_>, s: &AdSyncSettings, out: &mut Vec<SyncParam>) -> Result<()> {
    for ou in s.ou.split("||").filter(|o| !o.is_empty()) {
        let sub = AdSyncSettings { ou: ou.to_string(), ..s.clone() };
        let mut dir = open(&ad_domain(ou, s.use_ssl))?;
        let found = dir.search(ou, Scope::Base, OU_FILTER, &OU_ATTRS)?;
        let Some(e) = found.first() else { continue };
        if s.create_root_node {
            let mut folder = folder_param(e);
            source_ou_with(dir.as_mut(), open, &sub, &mut folder.children)?;
            out.push(folder);
        } else {
            source_ou_with(dir.as_mut(), open, &sub, out)?;
        }
    }
    Ok(())
}

/// `CreateADSourceStructureList_Groups`: grupperna (DN) på var sin rad (`Environment.NewLine`, tomma rader
/// hoppas över). Medlemmarna blir anslutningar med samma kod som datorerna i en OU (även `ExternalId`,
/// `GetByteArrayAsStringFromResponse("objectSid")`); en medlem som redan finns i källan (samma
/// `ExternalId`, `SyncParameter.Equals`) – t.ex. med i två grupper – läggs inte till igen.
pub fn source_groups(open: &mut Open<'_>, s: &AdSyncSettings, out: &mut Vec<SyncParam>) -> Result<()> {
    let fields = computer_fields(s);
    let attrs: Vec<&str> = fields.iter().map(String::as_str).collect();
    for group in s.ou.split("\r\n").filter(|g| !g.is_empty()) {
        let mut dir = open(&ad_domain(group, s.use_ssl))?;
        let found = dir.search(group, Scope::Base, &format!("cn={}", first_cn(group)), &["member"])?;
        let Some(g) = found.first() else {
            return Err(Error::InvalidSource(format!("gruppen ”{group}” hittades inte i katalogen")));
        };
        for member in g.texts("member") {
            let entries = dir.search(&member, Scope::Base, &format!("cn={}", first_cn(&member)), &attrs)?;
            if let Some(p) = entries.first().and_then(|e| computer_param(e, s))
                && !out.iter().any(|q| q.external_id == p.external_id)
            {
                out.push(p);
            }
        }
    }
    Ok(())
}

/// Källan för blocket (`SyncAD`: typ och `SingleOU`). Query ger en tom källa.
pub fn build_source(open: &mut Open<'_>, s: &AdSyncSettings) -> Result<Vec<SyncParam>> {
    if s.ou.is_empty() {
        return Err(Error::InvalidSource("ingen OU är angiven (OUNotSpecified)".into()));
    }
    let mut out = Vec::new();
    match s.sync_type {
        0 if s.single_ou => source_ou(open, s, &mut out)?,
        0 => source_multiple_ou(open, s, &mut out)?,
        1 => source_groups(open, s, &mut out)?,
        _ => {}
    }
    Ok(out)
}

/// `SyncAD` efter källan: `SyncSubObjects` med AD-kolumnerna och synkvalen.
pub fn apply(snapshot: &mut Snapshot, folder: Uuid, s: &AdSyncSettings, source: &[SyncParam]) -> Result<SyncReport> {
    if snapshot.item(folder).map(|i| i.node_type) != Some(NodeType::FolderConnections) {
        return Err(Error::InvalidSource("synkmålet är ingen anslutningsmapp".into()));
    }
    let cols = SyncColumns::ad(s.no_description, s.no_destination);
    let opts = SyncOptions { delete: s.delete_option, sync_external_id: true, ignore_destination: s.ignore_destination };
    crate::rocket::sync_sub_objects(snapshot, folder, source, &cols, opts)
}

/// Antal anslutningar i källan.
pub fn count(source: &[SyncParam]) -> usize {
    source.iter().map(|p| if p.folder { count(&p.children) } else { 1 }).sum()
}

/// Ansluter till katalogen (som `LdapConnection`): `server` är domänen eller `värd[:port]`,
/// `ssl` LDAPS, `cred` = `None` för den inloggades Windows-identitet (Negotiate i båda fallen).
#[cfg(windows)]
pub fn connect(server: &str, ssl: bool, cred: Option<&Credential>) -> Result<Box<dyn Directory>> {
    Ok(Box::new(win::WinLdap::connect(server, ssl, cred)?))
}

#[cfg(not(windows))]
pub fn connect(_server: &str, _ssl: bool, _cred: Option<&Credential>) -> Result<Box<dyn Directory>> {
    Err(Error::InvalidSource("AD-synken (Windows LDAP) finns bara i Windows".into()))
}

#[cfg(windows)]
mod win {
    use super::{Credential, Directory, Entry, Scope};
    use crate::{Error, Result};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Networking::Ldap::*;

    /// `LDAP_AUTH_NEGOTIATE` (ADSI och `LdapConnection` använder Negotiate).
    const AUTH_NEGOTIATE: u32 = 0x0486;
    const SEC_WINNT_AUTH_IDENTITY_UNICODE: u32 = 2;

    #[repr(C)]
    struct AuthIdentity {
        user: *const u16,
        user_length: u32,
        domain: *const u16,
        domain_length: u32,
        password: *const u16,
        password_length: u32,
        flags: u32,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn from_wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
    }

    fn error(what: &str, code: u32) -> Error {
        let text = unsafe { from_wide(ldap_err2stringW(code)) };
        Error::InvalidSource(format!("{what}: {text} (LDAP {code})"))
    }

    pub struct WinLdap {
        ld: *mut LDAP,
    }

    // Handtaget används bara från en tråd i taget.
    unsafe impl Send for WinLdap {}

    impl WinLdap {
        pub fn connect(server: &str, ssl: bool, cred: Option<&Credential>) -> Result<Self> {
            let host = wide(server);
            let port = if ssl { 636 } else { 389 };
            let ld = unsafe { if ssl { ldap_sslinitW(host.as_ptr(), port, 1) } else { ldap_initW(host.as_ptr(), port) } };
            if ld.is_null() {
                return Err(error(&format!("kunde inte öppna katalogen ”{server}”"), unsafe { LdapGetLastError() }));
            }
            let me = WinLdap { ld };
            let version: u32 = 3;
            unsafe {
                ldap_set_optionW(ld, LDAP_OPT_PROTOCOL_VERSION as i32, &version as *const u32 as *const _);
                // LDAP_OPT_OFF: hänvisningar följs inte.
                ldap_set_optionW(ld, LDAP_OPT_REFERRALS as i32, null());
            }
            let mut timeout = LDAP_TIMEVAL { tv_sec: 30, tv_usec: 0 };
            let rc = unsafe { ldap_connect(ld, &mut timeout) };
            if rc != 0 {
                return Err(error(&format!("kunde inte ansluta till katalogen ”{server}”"), rc));
            }
            let rc = match cred {
                None => unsafe { ldap_bind_sW(ld, null(), null(), AUTH_NEGOTIATE) },
                Some(c) => {
                    let (user, domain) = c.identity(server);
                    let (u, d, p) = (wide(&user), wide(&domain), wide(&c.password));
                    let id = AuthIdentity {
                        user: u.as_ptr(),
                        user_length: (u.len() - 1) as u32,
                        domain: d.as_ptr(),
                        domain_length: (d.len() - 1) as u32,
                        password: p.as_ptr(),
                        password_length: (p.len() - 1) as u32,
                        flags: SEC_WINNT_AUTH_IDENTITY_UNICODE,
                    };
                    unsafe { ldap_bind_sW(ld, null(), &id as *const AuthIdentity as *const u16, AUTH_NEGOTIATE) }
                }
            };
            if rc != 0 {
                let who = if cred.is_some() { "inloggningsuppgiften" } else { "din Windows-identitet" };
                return Err(error(&format!("inloggningen mot katalogen ”{server}” med {who} misslyckades"), rc));
            }
            Ok(me)
        }
    }

    impl Drop for WinLdap {
        fn drop(&mut self) {
            unsafe { ldap_unbind(self.ld) };
        }
    }

    impl Directory for WinLdap {
        fn search(&mut self, base: &str, scope: Scope, filter: &str, attrs: &[&str]) -> Result<Vec<Entry>> {
            let base_w = wide(base);
            let filter_w = wide(filter);
            let attrs_w: Vec<Vec<u16>> = attrs.iter().map(|a| wide(a)).collect();
            let mut list: Vec<*const u16> = attrs_w.iter().map(|a| a.as_ptr()).collect();
            list.push(null());
            let mut res: *mut LDAPMessage = null_mut();
            let rc = unsafe { ldap_search_sW(self.ld, base_w.as_ptr(), scope as u32, filter_w.as_ptr(), list.as_ptr(), 0, &mut res) };
            let _free = Free(res);
            // Även 32 = noSuchObject är ett fel: `LdapConnection.SendRequest` kastar, och synken
            // avbryts i stället för att ta bort mappens objekt.
            if rc != 0 {
                return Err(error(&format!("sökningen i ”{base}” misslyckades"), rc));
            }
            let mut out = Vec::new();
            let mut e = unsafe { ldap_first_entry(self.ld, res) };
            while !e.is_null() {
                let dn_p = unsafe { ldap_get_dnW(self.ld, e) };
                let dn = unsafe { from_wide(dn_p) };
                if !dn_p.is_null() {
                    unsafe { ldap_memfreeW(dn_p) };
                }
                let mut entry = Entry { dn, attrs: Vec::new() };
                for (name, w) in attrs.iter().zip(&attrs_w) {
                    let vals = unsafe { ldap_get_values_lenW(self.ld, e, w.as_ptr()) };
                    if vals.is_null() {
                        continue;
                    }
                    let n = unsafe { ldap_count_values_len(vals) } as usize;
                    let mut v = Vec::with_capacity(n);
                    for i in 0..n {
                        let b = unsafe { &**vals.add(i) };
                        v.push(unsafe { std::slice::from_raw_parts(b.bv_val as *const u8, b.bv_len as usize) }.to_vec());
                    }
                    unsafe { ldap_value_free_len(vals) };
                    entry.attrs.push((name.to_string(), v));
                }
                out.push(entry);
                e = unsafe { ldap_next_entry(self.ld, e) };
            }
            Ok(out)
        }
    }

    struct Free(*mut LDAPMessage);
    impl Drop for Free {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ldap_msgfree(self.0) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotish_core::Protocol;
    use remotish_core::ids::ROOT_CONNECTIONS;
    use remotish_core::rocket_sync::DeleteOption;

    /// En katalog i minnet med OU:er, datorer och en grupp.
    struct Fake(Vec<Entry>);

    fn e(dn: &str, attrs: &[(&str, &str)]) -> Entry {
        Entry { dn: dn.into(), attrs: attrs.iter().map(|(k, v)| (k.to_string(), vec![v.as_bytes().to_vec()])).collect() }
    }

    fn parent(dn: &str) -> &str {
        dn.split_once(',').map(|x| x.1).unwrap_or("")
    }

    impl Directory for Fake {
        fn search(&mut self, base: &str, scope: Scope, filter: &str, _attrs: &[&str]) -> Result<Vec<Entry>> {
            let is_ou = |x: &Entry| x.dn.starts_with("OU=") || x.dn.starts_with("CN=Computers");
            Ok(self
                .0
                .iter()
                .filter(|x| match scope {
                    Scope::Base => x.dn == base,
                    Scope::OneLevel => parent(&x.dn) == base,
                    Scope::Subtree => x.dn.ends_with(base),
                })
                .filter(|x| match filter {
                    OU_FILTER => is_ou(x),
                    "objectCategory=computer" => !is_ou(x) && !x.dn.starts_with("CN=Grp"),
                    _ => true,
                })
                .cloned()
                .collect())
        }
    }

    fn directory() -> Vec<Entry> {
        let mut g = e("CN=Grp,OU=Servrar,DC=x,DC=y", &[("Name", "Grp")]);
        g.attrs.push(("member".into(), vec![b"CN=SRV1,OU=Servrar,DC=x,DC=y".to_vec(), b"CN=PC2,OU=Klienter,OU=Servrar,DC=x,DC=y".to_vec()]));
        vec![
            e("OU=Servrar,DC=x,DC=y", &[("Name", "Servrar"), ("distinguishedName", "OU=Servrar,DC=x,DC=y"), ("objectGuid", "\u{1}\u{2}")]),
            e("OU=Klienter,OU=Servrar,DC=x,DC=y", &[("Name", "Klienter"), ("distinguishedName", "OU=Klienter,OU=Servrar,DC=x,DC=y"), ("objectGuid", "\u{3}"), ("Description", "PC")]),
            e("CN=SRV1,OU=Servrar,DC=x,DC=y", &[("Name", "SRV1"), ("dNSHostName", "srv1.x.y"), ("objectSid", "\u{1}\u{5}"), ("operatingSystem", "Windows Server 2022"), ("Description", "Webb"), ("location", "Rum 1")]),
            e("CN=SRV2,OU=Servrar,DC=x,DC=y", &[("Name", "SRV2"), ("dNSHostName", "srv2.x.y"), ("objectSid", "\u{2}"), ("operatingSystem", "Windows Server 2019"), ("userAccountControl", "4098")]),
            e("CN=PC2,OU=Klienter,OU=Servrar,DC=x,DC=y", &[("Name", "PC2"), ("dNSHostName", "pc2.x.y"), ("objectSid", "\u{9}"), ("operatingSystem", "Windows 11 Pro")]),
            g,
        ]
    }

    fn build(s: &AdSyncSettings) -> Vec<SyncParam> {
        let dir = directory();
        let mut opened = Vec::new();
        let r = build_source(
            &mut |domain: &str| {
                opened.push(domain.to_string());
                Ok(Box::new(Fake(dir.clone())) as Box<dyn Directory>)
            },
            s,
        )
        .unwrap();
        assert!(opened.iter().all(|d| d == "x.y"), "domänen ur DC=-delarna: {opened:?}");
        r
    }

    #[test]
    fn ou_sync() {
        let base = AdSyncSettings { ou: "OU=Servrar,DC=x,DC=y".into(), protocol: Protocol::Ssh, ..Default::default() };
        // Standard: struktur, inaktiverade med, NameName.
        let src = build(&base);
        assert_eq!(count(&src), 3);
        let folder = src.iter().find(|p| p.folder).unwrap();
        assert_eq!((folder.name.as_str(), folder.external_id.as_str(), folder.children[0].name.as_str()), ("Klienter", "3", "PC2"));
        let srv1 = src.iter().find(|p| p.name == "SRV1").unwrap();
        assert_eq!((srv1.computer_name.as_str(), srv1.external_id.as_str(), srv1.protocol, srv1.description.as_str()), ("SRV1", "15", Some(Protocol::Ssh), "Webb"));
        // Utan struktur: bara datorerna direkt i OU:n; utan inaktiverade: SRV2 bort.
        let flat = build(&AdSyncSettings { include_structure: false, sync_deactivated_objects: false, ..base.clone() });
        assert_eq!(flat.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["SRV1"]);
        // FlatSync: undermappens datorer direkt i listan.
        let f = build(&AdSyncSettings { flat_sync: true, ..base.clone() });
        assert!(f.iter().all(|p| !p.folder) && f.len() == 3);
        // Undantagen OU och OS-filter.
        let ex = build(&AdSyncSettings { exclude_ou: "OU=Klienter,OU=Servrar,DC=x,DC=y".into(), ..base.clone() });
        assert_eq!(count(&ex), 2);
        assert!(build(&AdSyncSettings { exclude_ou: base.ou.clone(), ..base.clone() }).is_empty(), "hela OU:n undantagen");
        assert_eq!(count(&build(&AdSyncSettings { sync_only_os_type: 2, ..base.clone() })), 1, "bara klienter");
        // NameMapping och Custom1.
        let names = |m: i64| {
            let s = build(&AdSyncSettings { name_mapping: m, custom: ["location".into(), String::new(), String::new()], ..base.clone() });
            let p = s.into_iter().find(|p| p.external_id == "15").unwrap();
            (p.name, p.computer_name, p.custom[0].clone())
        };
        assert_eq!(names(0), ("SRV1".into(), "SRV1".into(), Some("Rum 1".into())));
        assert_eq!(names(1), ("SRV1".into(), "srv1.x.y".into(), Some("Rum 1".into())));
        assert_eq!(names(2), ("srv1.x.y".into(), "srv1.x.y".into(), Some("Rum 1".into())));
        assert_eq!(names(3), ("SRV1 (Webb)".into(), "srv1.x.y".into(), Some("Rum 1".into())));
        assert_eq!(names(4), ("SRV1 (Webb)".into(), "srv1.x.y".into(), Some("Rum 1".into())));
    }

    #[test]
    fn multiple_ou_groups_and_query() {
        let multi = AdSyncSettings { ou: "OU=Klienter,OU=Servrar,DC=x,DC=y||OU=Saknas,DC=x,DC=y".into(), single_ou: false, ..Default::default() };
        let m = build(&multi);
        assert_eq!(m.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["PC2"], "utan CreateRootNode direkt i mappen; en post som inte är en OU hoppas över");
        let root = build(&AdSyncSettings { create_root_node: true, ..multi });
        assert_eq!((root[0].name.as_str(), root[0].folder, root[0].children[0].name.as_str()), ("Klienter", true, "PC2"));
        let groups = build(&AdSyncSettings { sync_type: 1, ou: "CN=Grp,OU=Servrar,DC=x,DC=y".into(), ..Default::default() });
        assert_eq!(groups.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["SRV1", "PC2"]);
        let q = build(&AdSyncSettings { sync_type: 2, ou: "(cn=*)".into(), ..Default::default() });
        assert!(q.is_empty(), "Query: tom källa");
        assert!(build_source(&mut |_: &str| unreachable!(), &AdSyncSettings::default()).unwrap_err().to_string().contains("OUNotSpecified"));
        // En dator i två grupper kommer med en gång (SyncParameter.Equals på ExternalId); tomma rader hoppas över.
        let two = build(&AdSyncSettings { sync_type: 1, ou: "CN=Grp,OU=Servrar,DC=x,DC=y\r\n\r\nCN=Grp,OU=Servrar,DC=x,DC=y".into(), ..Default::default() });
        assert_eq!(two.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["SRV1", "PC2"]);
        // Custom1–3 utan attribut är "" (tömmer anslutningens fält), som `SyncParameter`.
        assert!(two.iter().all(|p| p.custom == [Some(String::new()), Some(String::new()), Some(String::new())]));
        assert_eq!(first_cn("CN=Grp A,OU=X,DC=y"), "Grp A");
        assert!(ou_in_excludes("OU=A", "OU=B||OU=A") && !ou_in_excludes("OU=A", "ou=a"));
    }

    /// .NET:s `DirectoryAttribute` och `GetByteArrayFromResponse`/`GetStringFromResponse`, och
    /// inloggningens namn/domän som `DirProvider`.
    #[test]
    fn values_and_identity() {
        // Giltig UTF-8 med flerbytetecken: tecknens låga byte ("ä" C3 A4 → E4, "€" E2 82 AC → AC).
        assert_eq!(dotnet_bytes(&[1, 0xC3, 0xA4, 0xE2, 0x82, 0xAC, 0]), vec![1, 0xE4, 0xAC, 0]);
        // Inte giltig UTF-8: byten som de är.
        assert_eq!(dotnet_bytes(&[1, 0xC3, 0xFF]), vec![1, 0xC3, 0xFF]);
        let e = Entry { dn: String::new(), attrs: vec![("objectSid".into(), vec![vec![1, 0xC3, 0xA4]]), ("x".into(), vec![vec![0xFF]])] };
        assert_eq!(e.bytes_decimal("objectsid"), "1228");
        assert_eq!(e.text("x"), "System.Byte[]");
        let c = |u: &str| Credential { user: u.into(), ..Default::default() };
        assert_eq!(c("adm").identity("corp.local"), ("adm".into(), "corp.local".into()));
        assert_eq!(c("adm@corp").identity("corp.local:636"), ("adm".into(), "corp".into()));
        assert_eq!(c("CORP\\adm").identity("corp.local"), ("adm".into(), "CORP".into()));
    }

    /// Hela synken: struktur med `ExternalId`, ny dator, borttagen dator, `NoDescription`.
    #[test]
    fn applies_ad_sync() {
        let mut s = Snapshot::with_rocket_roots();
        let f = s.add_folder(ROOT_CONNECTIONS, "AD").unwrap();
        let set = AdSyncSettings { ou: "OU=Servrar,DC=x,DC=y".into(), ..Default::default() };
        let src = build(&set);
        let r = apply(&mut s, f, &set, &src).unwrap();
        assert_eq!(r.added, 3);
        let srv1 = s.items.iter().find(|i| i.text == "SRV1").unwrap().clone();
        assert_eq!((srv1.external_id.as_deref(), srv1.description.as_deref()), (Some("15"), Some("Webb")));
        let less: Vec<SyncParam> = src.iter().filter(|p| p.name != "SRV2").cloned().collect();
        let r = apply(&mut s, f, &AdSyncSettings { delete_option: DeleteOption::Delete, no_description: true, ..set.clone() }, &less).unwrap();
        assert_eq!((r.added, r.removed), (0, 1));
        let r = apply(&mut s, f, &AdSyncSettings { delete_option: DeleteOption::Nothing, ..set }, &[]).unwrap();
        assert_eq!(r.removed, 0, "Nothing lämnar allt");
    }
}
