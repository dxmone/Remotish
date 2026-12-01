//! Active Directory-synk: hämtar datorobjekt via LDAP och gör dem till anslutningar.
//!
//! Inloggning sker med enkel bindning (simple bind) med DN, UPN (`user@domän`) eller
//! `DOMÄN\användare`. Kerberos/NTLM stöds inte. Stora kataloger hämtas med sidindelad sökning
//! (RFC 2696, "paged results"), så AD:s gräns på 1000 träffar per sökning spelar ingen roll.

use crate::engine::{self, Desired};
use crate::{Error, Result, SyncReport};
use ldap3::adapters::{Adapter, EntriesOnly, PagedResults};
use ldap3::{LdapConn, LdapConnSettings, Scope, SearchEntry};
use remotish_core::{ConnectionSettings, NodeType, Protocol, Snapshot};
use std::time::Duration;
use uuid::Uuid;

/// Standardfilter: alla datorobjekt.
pub const DEFAULT_FILTER: &str = "(objectClass=computer)";

/// Standardstorlek på sidorna i sidindelad sökning (AD:s MaxPageSize är 1000).
pub const DEFAULT_PAGE_SIZE: i32 = 500;

/// `userAccountControl`-flaggan ACCOUNTDISABLE.
const UAC_ACCOUNTDISABLE: u32 = 0x2;

/// Prefix för `external_id` på undermappar som skapas av OU-strukturen.
const OU_FOLDER_PREFIX: &str = "ad-ou:";

/// Var och hur datorobjekten hämtas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdSource {
    /// `ldap://värd[:port]` eller `ldaps://värd[:port]`.
    pub url: String,
    /// Bindningsidentitet: DN, UPN (`admin@exempel.se`) eller `DOMÄN\admin`. Tom = anonym bindning.
    pub bind_user: String,
    pub password: String,
    /// Var sökningen börjar, t.ex. `OU=Servrar,DC=exempel,DC=se`.
    pub base_dn: String,
    /// LDAP-filter; tomt betyder [`DEFAULT_FILTER`].
    pub filter: String,
    /// Ta med inaktiverade datorkonton.
    pub include_disabled: bool,
    /// Hoppa över certifikatkontroll för `ldaps://` (t.ex. självsignerade DC-certifikat).
    pub no_tls_verify: bool,
    /// Antal poster per sida i den sidindelade sökningen.
    pub page_size: i32,
    /// Tidsgräns för anslutning och varje LDAP-operation.
    pub timeout: Duration,
}

impl AdSource {
    pub fn new(
        url: impl Into<String>,
        bind_user: impl Into<String>,
        password: impl Into<String>,
        base_dn: impl Into<String>,
    ) -> Self {
        Self {
            url: url.into(),
            bind_user: bind_user.into(),
            password: password.into(),
            base_dn: base_dn.into(),
            filter: DEFAULT_FILTER.into(),
            include_disabled: false,
            no_tls_verify: false,
            page_size: DEFAULT_PAGE_SIZE,
            timeout: Duration::from_secs(30),
        }
    }
}

/// Ett datorobjekt från AD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdComputer {
    /// Datornamnet (`name`/`cn`).
    pub name: String,
    pub dns_host_name: Option<String>,
    pub description: Option<String>,
    pub operating_system: Option<String>,
    pub distinguished_name: String,
    /// objectGUID i vanlig textform (som `Get-ADComputer` visar den), gemener.
    pub object_guid: Option<String>,
    pub disabled: bool,
}

impl AdComputer {
    /// Stabilt id för synken: objectGUID, annars DN.
    pub fn external_id(&self) -> String {
        self.object_guid
            .clone()
            .unwrap_or_else(|| self.distinguished_name.to_ascii_lowercase())
    }

    /// Värden att ansluta till: dNSHostName, annars datornamnet.
    pub fn host(&self) -> String {
        self.dns_host_name
            .clone()
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| self.name.clone())
    }
}

fn first(entry: &SearchEntry, attr: &str) -> Option<String> {
    entry
        .attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(attr))
        .and_then(|(_, v)| v.first())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn first_bin<'a>(entry: &'a SearchEntry, attr: &str) -> Option<&'a [u8]> {
    entry
        .bin_attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(attr))
        .and_then(|(_, v)| v.first())
        .map(Vec::as_slice)
}

fn to_computer(entry: SearchEntry) -> AdComputer {
    let name = first(&entry, "name")
        .or_else(|| first(&entry, "cn"))
        .or_else(|| first(&entry, "sAMAccountName").map(|s| s.trim_end_matches('$').to_string()))
        .unwrap_or_else(|| rdn_value(&entry.dn).unwrap_or_default());
    // objectGUID lagras i AD:s blandade byteordning (de tre första fälten little-endian).
    let object_guid = first_bin(&entry, "objectGUID")
        .and_then(|b| <[u8; 16]>::try_from(b).ok())
        .map(|b| Uuid::from_bytes_le(b).hyphenated().to_string());
    let uac = first(&entry, "userAccountControl")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0) as u32;
    AdComputer {
        name,
        dns_host_name: first(&entry, "dNSHostName"),
        description: first(&entry, "description"),
        operating_system: first(&entry, "operatingSystem"),
        distinguished_name: entry.dn,
        object_guid,
        disabled: uac & UAC_ACCOUNTDISABLE != 0,
    }
}

/// Hämtar alla datorobjekt som matchar källans filter.
pub fn fetch_computers(source: &AdSource) -> Result<Vec<AdComputer>> {
    let url = source.url.trim();
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("ldap://") || lower.starts_with("ldaps://")) {
        return Err(Error::InvalidSource(format!(
            "URL:en måste börja med ldap:// eller ldaps://: {url}"
        )));
    }
    if source.base_dn.trim().is_empty() {
        return Err(Error::InvalidSource("bas-DN saknas".into()));
    }
    let settings = LdapConnSettings::new()
        .set_conn_timeout(source.timeout)
        .set_no_tls_verify(source.no_tls_verify);
    let mut ldap = LdapConn::with_settings(settings, url)?;
    ldap.with_timeout(source.timeout)
        .simple_bind(&source.bind_user, &source.password)?
        .success()?;

    let filter = if source.filter.trim().is_empty() {
        DEFAULT_FILTER
    } else {
        source.filter.trim()
    };
    let attrs = [
        "name",
        "cn",
        "sAMAccountName",
        "dNSHostName",
        "description",
        "operatingSystem",
        "objectGUID",
        "userAccountControl",
    ];
    let adapters: Vec<Box<dyn Adapter<'_, &str, Vec<&str>>>> = vec![
        Box::new(EntriesOnly::new()),
        Box::new(PagedResults::new(source.page_size.clamp(1, 1000))),
    ];
    let mut search = ldap.with_timeout(source.timeout).streaming_search_with(
        adapters,
        source.base_dn.trim(),
        Scope::Subtree,
        filter,
        attrs.to_vec(),
    )?;

    let mut out = Vec::new();
    while let Some(entry) = search.next()? {
        let computer = to_computer(SearchEntry::construct(entry));
        if source.include_disabled || !computer.disabled {
            out.push(computer);
        }
    }
    search.result().success()?;
    let _ = ldap.unbind();
    out.sort_by_key(|c| c.name.to_lowercase());
    Ok(out)
}

/// Delar ett DN i RDN-komponenter med hänsyn till `\,`-escape.
fn split_dn(dn: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for c in dn.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
        } else if c == '\\' {
            cur.push(c);
            escaped = true;
        } else if c == ',' {
            parts.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur.trim().to_string());
    }
    parts
}

fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn rdn_value(dn: &str) -> Option<String> {
    split_dn(dn)
        .first()
        .and_then(|rdn| rdn.split_once('='))
        .map(|(_, v)| unescape(v))
}

/// Mappväg (yttersta först) för ett objekt, relativt `base_dn`: alla OU/CN-nivåer mellan objektet
/// och basen. Utan bas används bara OU-nivåerna.
pub fn ou_path(distinguished_name: &str, base_dn: Option<&str>) -> Vec<String> {
    let parts = split_dn(distinguished_name);
    let containers = parts.get(1..).unwrap_or_default();
    let relevant: Vec<&String> = match base_dn.map(split_dn).filter(|b| !b.is_empty()) {
        Some(base) if containers.len() >= base.len() => {
            let tail = &containers[containers.len() - base.len()..];
            let matches = tail
                .iter()
                .zip(&base)
                .all(|(a, b)| a.replace(' ', "").eq_ignore_ascii_case(&b.replace(' ', "")));
            if matches {
                containers[..containers.len() - base.len()].iter().collect()
            } else {
                containers
                    .iter()
                    .filter(|p| p.to_ascii_uppercase().starts_with("OU="))
                    .collect()
            }
        }
        _ => containers
            .iter()
            .filter(|p| p.to_ascii_uppercase().starts_with("OU="))
            .collect(),
    };
    relevant
        .iter()
        .rev()
        .filter_map(|rdn| rdn.split_once('='))
        .map(|(_, v)| unescape(v))
        .collect()
}

/// Inställningar för [`apply_ad_sync_with_options`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdSyncOptions {
    /// Protokoll för nya anslutningar. Befintliga anslutningar behåller sitt protokoll.
    pub protocol: Protocol,
    /// Spegla OU-strukturen som undermappar.
    pub ou_subfolders: bool,
    /// Bas-DN som OU-vägen räknas relativt (normalt samma som [`AdSource::base_dn`]).
    pub base_dn: Option<String>,
}

/// Fyller `folder_id` med en anslutning per dator (platt, utan undermappar).
pub fn apply_ad_sync(
    snapshot: &mut Snapshot,
    folder_id: Uuid,
    computers: &[AdComputer],
    protocol: Protocol,
) -> Result<SyncReport> {
    apply_ad_sync_with_options(
        snapshot,
        folder_id,
        computers,
        &AdSyncOptions {
            protocol,
            ou_subfolders: false,
            base_dn: None,
        },
    )
}

/// Fyller `folder_id` med en anslutning per dator.
///
/// Namn = datornamn, värd = dNSHostName (annars datornamnet), beskrivning = AD-beskrivningen,
/// `external_id` = objectGUID. Befintliga synkade anslutningar uppdateras (namn, värd,
/// beskrivning, plats); övriga inställningar som användaren ändrat behålls.
pub fn apply_ad_sync_with_options(
    snapshot: &mut Snapshot,
    folder_id: Uuid,
    computers: &[AdComputer],
    options: &AdSyncOptions,
) -> Result<SyncReport> {
    let desired: Vec<Desired> = computers
        .iter()
        .map(|c| Desired {
            external_id: c.external_id(),
            path: if options.ou_subfolders {
                ou_path(&c.distinguished_name, options.base_dn.as_deref())
            } else {
                Vec::new()
            },
            text: c.name.clone(),
            description: c.description.clone(),
        })
        .collect();
    engine::sync(
        snapshot,
        folder_id,
        NodeType::Connection,
        OU_FOLDER_PREFIX,
        &desired,
        |s, parent, i| {
            let c = &computers[i];
            let settings = ConnectionSettings {
                protocol: options.protocol,
                host: c.host(),
                ..Default::default()
            };
            Ok(s.add_connection(parent, &c.name, &settings)?)
        },
        |s, id, i| {
            let host = computers[i].host();
            let mut settings = s
                .connection_settings(id)
                .unwrap_or_else(|| ConnectionSettings {
                    protocol: options.protocol,
                    ..Default::default()
                });
            if settings.host == host {
                return Ok(false);
            }
            settings.host = host;
            s.set_connection_settings(id, &settings)?;
            Ok(true)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ou_paths() {
        let dn = "CN=SRV01,OU=Web\\, Prod,OU=Servers,DC=ex,DC=se";
        assert_eq!(ou_path(dn, None), vec!["Servers", "Web, Prod"]);
        assert_eq!(
            ou_path(dn, Some("OU=Servers,DC=ex,DC=se")),
            vec!["Web, Prod"]
        );
        assert_eq!(
            ou_path(dn, Some("ou=servers, dc=ex, dc=se")),
            vec!["Web, Prod"]
        );
        assert_eq!(
            ou_path("CN=PC1,CN=Computers,DC=ex,DC=se", Some("DC=ex,DC=se")),
            vec!["Computers"]
        );
        assert!(ou_path("CN=PC1,CN=Computers,DC=ex,DC=se", None).is_empty());
        assert_eq!(rdn_value(dn).as_deref(), Some("SRV01"));
    }

    fn pc(name: &str, guid: &str, host: Option<&str>, dn: &str) -> AdComputer {
        AdComputer {
            name: name.into(),
            dns_host_name: host.map(Into::into),
            description: None,
            operating_system: None,
            distinguished_name: dn.into(),
            object_guid: Some(guid.into()),
            disabled: false,
        }
    }

    #[test]
    fn idempotent_and_keeps_user_items() {
        use remotish_core::ids::ROOT_CONNECTIONS;
        let mut s = Snapshot::with_rocket_roots();
        let folder = s.add_folder(ROOT_CONNECTIONS, "AD").unwrap();
        let own = s
            .add_connection(folder, "egen", &ConnectionSettings::default())
            .unwrap();
        let list = vec![
            pc("A", "g1", Some("a.ex.se"), "CN=A,OU=X,DC=ex,DC=se"),
            pc("B", "g2", None, "CN=B,DC=ex,DC=se"),
        ];
        let opts = AdSyncOptions {
            protocol: Protocol::Rdp,
            ou_subfolders: true,
            base_dn: Some("DC=ex,DC=se".into()),
        };
        let r = apply_ad_sync_with_options(&mut s, folder, &list, &opts).unwrap();
        assert_eq!(
            r,
            SyncReport {
                added: 2,
                updated: 0,
                removed: 0
            }
        );
        let r = apply_ad_sync_with_options(&mut s, folder, &list, &opts).unwrap();
        assert_eq!(r, SyncReport::default());
        let r = apply_ad_sync_with_options(&mut s, folder, &list[1..], &opts).unwrap();
        assert_eq!(
            r,
            SyncReport {
                added: 0,
                updated: 0,
                removed: 1
            }
        );
        assert!(s.item(own).is_some(), "egna objekt lämnas orörda");
        assert!(
            !s.items.iter().any(|i| i.text == "X"),
            "tom OU-mapp tas bort"
        );
    }
}
