//! Rocket Remote Desktop-miljö på Microsoft SQL Server.
//!
//! Läser samma tabeller som Rocket (`Items`, `ItemProperties`, `ItemPropertiesUsage`), så att
//! Remotish kan användas mot befintlig infrastruktur. Skrivning sker via databasens egna
//! stored procedures.

mod conn;
pub mod rocket_blocks;
pub mod summary;

use remotish_core::security::{self, Assignment, GroupMember, RocketUser, Security, SecurityGroup, SecurityUsage, UserType};
use remotish_core::settings::REMOTISH_CONNECTION_BLOCK;
use remotish_core::item_state::{ItemState, StateType};
use remotish_core::{Change, Item, NodeType, PropertyBlock, Snapshot, SqlAuthType, ids};
use tiberius::{AuthMethod, Config, EncryptionLevel, Row};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum SqlError {
    #[error("SQL Server: {0}")]
    Tds(#[from] tiberius::error::Error),
    #[error("nätverk: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0} stöds inte ännu i Remotish")]
    UnsupportedAuth(&'static str),
    #[error("databasen ser inte ut som en Rocket-miljö: tabellen {0} saknas")]
    NotRocketSchema(&'static str),
    #[error("{0}")]
    Rocket(String),
}

/// En post i Rockets `Logs` (`LogTypes`: Error 0, Change 1, History 2, Security 3, Logbook 4, ItemState 5).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub id: Uuid,
    pub log_type: i32,
    /// UTC, RFC 3339 (Rocket skriver `getutcdate()`).
    pub timestamp: String,
    pub username: String,
    pub item_name: String,
    pub item_id: Uuid,
    pub computer: String,
    pub details: String,
}

pub type Result<T> = std::result::Result<T, SqlError>;

/// Inloggningsuppgifter. Lösenord hålls bara i minnet.
#[derive(Clone)]
pub enum SqlCredentials {
    Windows,
    SqlLogin { username: String, password: String },
    /// Färdig Entra ID-åtkomsttoken (för Azure SQL).
    AccessToken(String),
}

impl std::fmt::Debug for SqlCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Windows => f.write_str("Windows"),
            Self::SqlLogin { username, .. } => write!(f, "SqlLogin({username}, ***)"),
            Self::AccessToken(_) => f.write_str("AccessToken(***)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SqlTarget {
    /// Värdnamn eller IP.
    pub server: String,
    /// Namngiven instans, t.ex. `SQLEXPRESS`. Löses via SQL Browser.
    pub instance: Option<String>,
    pub port: Option<u16>,
    pub database: String,
    pub auth_type: SqlAuthType,
    pub credentials: SqlCredentials,
    /// Lita på serverns certifikat utan validering (vanligt med självsignerade certifikat internt).
    pub trust_server_certificate: bool,
}

impl SqlTarget {
    fn config(&self) -> Result<Config> {
        let mut config = Config::new();
        config.host(&self.server);
        if let Some(port) = self.port {
            config.port(port);
        }
        if let Some(instance) = &self.instance {
            config.instance_name(instance);
        }
        config.database(&self.database);
        config.application_name("Remotish");
        config.encryption(EncryptionLevel::Required);
        if self.trust_server_certificate {
            config.trust_cert();
        }

        let auth = match (&self.auth_type, &self.credentials) {
            (SqlAuthType::WindowsAuthentication, _) | (_, SqlCredentials::Windows) => windows_auth()?,
            (_, SqlCredentials::SqlLogin { username, password }) => AuthMethod::sql_server(username, password),
            (_, SqlCredentials::AccessToken(token)) => AuthMethod::aad_token(token),
        };
        if matches!(
            self.auth_type,
            SqlAuthType::AzureInteractive
                | SqlAuthType::AzureIntegrated
                | SqlAuthType::AzureManagedIdentity
                | SqlAuthType::AzureServicePrincipal
        ) && !matches!(self.credentials, SqlCredentials::AccessToken(_))
        {
            return Err(SqlError::UnsupportedAuth(self.auth_type.label()));
        }
        config.authentication(auth);
        Ok(config)
    }
}

#[cfg(windows)]
fn windows_auth() -> Result<AuthMethod> {
    Ok(AuthMethod::Integrated)
}

#[cfg(not(windows))]
fn windows_auth() -> Result<AuthMethod> {
    Err(SqlError::UnsupportedAuth("Windows-autentisering utanför Windows"))
}

pub struct RocketSqlStore {
    /// Återansluter av sig själv när anslutningen gått sönder (se `conn.rs`).
    client: conn::Conn,
}

impl RocketSqlStore {
    pub async fn connect(target: &SqlTarget) -> Result<Self> {
        Ok(Self { client: conn::Conn::connect(target).await? })
    }

    /// Kontrollerar att Rockets tabeller finns.
    pub async fn verify_schema(&mut self) -> Result<()> {
        const REQUIRED: [&str; 3] = ["Items", "ItemProperties", "ItemPropertiesUsage"];
        let rows = self
            .client
            .simple_query("SELECT name FROM sys.tables WHERE schema_id = SCHEMA_ID('dbo')")
            .await?
            .into_first_result()
            .await?;
        let names: Vec<String> = rows.iter().filter_map(|r| r.get::<&str, _>(0).map(str::to_string)).collect();
        for table in REQUIRED {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(table)) {
                return Err(SqlError::NotRocketSchema(table));
            }
        }
        Ok(())
    }

    /// Läser hela miljön. Inga lösenord dekrypteras; krypterade fält finns kvar orörda i `data`.
    pub async fn load(&mut self) -> Result<Snapshot> {
        self.verify_schema().await?;

        let items = self
            .client
            .simple_query(
                "SELECT ItemId, ParentItemId, UserId, NodeTypeId, Text, Description, ImageId, ExternalId, Private \
                 FROM dbo.Items",
            )
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(item_from_row)
            .collect::<Vec<_>>();

        let properties = self
            .client
            .simple_query("SELECT ItemId, UserId, RolePropertyId, Data FROM dbo.ItemProperties")
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(|r| PropertyBlock {
                item_id: r.get::<Uuid, _>(0).unwrap_or_default(),
                user_id: r.get::<Uuid, _>(1).unwrap_or_default(),
                role_property_id: r.get::<Uuid, _>(2).unwrap_or_default(),
                data: r.get::<&str, _>(3).unwrap_or_default().to_string(),
            })
            .collect::<Vec<_>>();

        let mut snapshot = Snapshot { items, properties, rocket_native_blocks: true, ..Default::default() };
        let connection_ids: Vec<Uuid> = snapshot
            .items
            .iter()
            .filter(|i| i.node_type == NodeType::Connection)
            .map(|i| i.id)
            .collect();
        for id in connection_ids {
            let s = summary::summarize(snapshot.properties_of(id).filter(|p| p.user_id.is_nil()));
            snapshot.summaries.insert(id, s);
        }
        reconcile_with_rocket(&mut snapshot);
        // Remotish egna block går före det som utvunnits ur Rockets block.
        snapshot.refresh_summaries();
        snapshot.security = self.load_security().await?;
        snapshot.usage = self.load_usage().await?;
        snapshot.roles = self.load_roles().await?;
        snapshot.refresh_environment_settings();
        Ok(snapshot)
    }

    /// Alla rader i `ItemPropertiesUsage` (personliga värden och arv, se `remotish_core::properties`).
    pub async fn load_usage(&mut self) -> Result<Vec<remotish_core::UsageRow>> {
        Ok(self
            .client
            .simple_query("SELECT ItemId, UserId, RolePropertyId, Usage FROM dbo.ItemPropertiesUsage")
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(|r| remotish_core::UsageRow {
                item_id: r.get::<Uuid, _>(0).unwrap_or_default(),
                user_id: r.get::<Uuid, _>(1).unwrap_or_default(),
                role_property_id: r.get::<Uuid, _>(2).unwrap_or_default(),
                usage: r.get::<i32, _>(3).unwrap_or(-1),
            })
            .collect())
    }

    /// Alla rader i Rockets `ItemRoles` (som `BaseItemRolesGet` med `Guid.Empty`). Saknas tabellen
    /// (äldre eller egen databas) blir listan tom.
    pub async fn load_roles(&mut self) -> Result<Vec<remotish_core::ItemRole>> {
        let exists = self
            .client
            .simple_query("SELECT COUNT(*) FROM sys.tables WHERE name = 'ItemRoles'")
            .await?
            .into_first_result()
            .await?
            .first()
            .and_then(|r| r.get::<i32, _>(0))
            == Some(1);
        if !exists {
            return Ok(Vec::new());
        }
        Ok(self
            .client
            .simple_query("SELECT ItemId, RoleId FROM dbo.ItemRoles ORDER BY ItemId")
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(|r| remotish_core::ItemRole { item_id: r.get::<Uuid, _>(0).unwrap_or_default(), role_id: r.get::<Uuid, _>(1).unwrap_or_default() })
            .collect())
    }

    /// Läser Rockets behörigheter. Saknas tabellerna (äldre eller egen databas) blir modellen tom.
    pub async fn load_security(&mut self) -> Result<Security> {
        let exists = self
            .client
            .simple_query("SELECT COUNT(*) FROM sys.tables WHERE name IN ('SecurityGroups', 'SecurityGroupUsers', 'SecurityAssignment')")
            .await?
            .into_first_result()
            .await?
            .first()
            .and_then(|r| r.get::<i32, _>(0))
            == Some(3);
        if !exists {
            return Ok(Security::default());
        }
        let groups = self
            .client
            .simple_query("SELECT GroupId, Groupname, Description FROM dbo.SecurityGroups")
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(|r| SecurityGroup {
                id: r.get::<Uuid, _>(0).unwrap_or_default(),
                name: r.get::<&str, _>(1).unwrap_or_default().to_string(),
                description: r.get::<&str, _>(2).unwrap_or_default().to_string(),
            })
            .collect();
        let members = self
            .client
            .simple_query("SELECT GroupId, Username, Domain, Sid, UserType FROM dbo.SecurityGroupUsers")
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(|r| GroupMember {
                group_id: r.get::<Uuid, _>(0).unwrap_or_default(),
                username: r.get::<&str, _>(1).unwrap_or_default().to_string(),
                domain: r.get::<&str, _>(2).unwrap_or_default().to_string(),
                sid: r.get::<&str, _>(3).unwrap_or_default().to_string(),
                user_type: UserType::from_code(r.get::<i32, _>(4).unwrap_or(-1)),
            })
            .collect();
        let assignments = self
            .client
            .simple_query("SELECT ItemId, GroupId, SecurityIdent FROM dbo.SecurityAssignment")
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(|r| Assignment {
                item_id: r.get::<Uuid, _>(0).unwrap_or_default(),
                group_id: r.get::<Uuid, _>(1).unwrap_or_default(),
                ident: r.get::<&str, _>(2).unwrap_or_default().to_string(),
            })
            .collect();
        // Säkerhetsblockets användning avgör om ett objekt har egna behörigheter eller ärver
        // (Rockets `DataAccessor.SecurityAssignmentsItemActiveGet`).
        let usage = self
            .client
            .query(
                "SELECT ItemId, UserId, Usage FROM dbo.ItemPropertiesUsage WHERE RolePropertyId = @P1",
                &[&security::BASE_SECURITY],
            )
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(|r| SecurityUsage {
                item_id: r.get::<Uuid, _>(0).unwrap_or_default(),
                user_id: r.get::<Uuid, _>(1).unwrap_or_default(),
                usage: r.get::<i32, _>(2).unwrap_or(-1),
            })
            .collect();
        // Miljöns `PermissionsSettings` (Rockets `ConfigDataAccessor.PermissionsSettings`).
        let settings_block = self
            .client
            .query(
                "SELECT Data FROM dbo.ItemProperties WHERE ItemId = @P1 AND RolePropertyId = @P2 AND UserId = @P3",
                &[&ids::GLOBAL_SETTINGS_ITEM, &security::PERMISSIONS_SETTINGS, &Uuid::nil()],
            )
            .await?
            .into_first_result()
            .await?
            .first()
            .and_then(|r| r.get::<&str, _>(0).map(str::to_string));
        let settings = rocket_blocks::permission_settings(settings_block.as_deref());
        let users = self.load_users().await?;
        Ok(Security { groups, members, assignments, usage, settings, users })
    }

    /// Rockets `Users` (ägare av privata objekt). Saknas tabellen blir listan tom.
    pub async fn load_users(&mut self) -> Result<Vec<RocketUser>> {
        let exists = self
            .client
            .simple_query("SELECT COUNT(*) FROM sys.tables WHERE name = 'Users'")
            .await?
            .into_first_result()
            .await?
            .first()
            .and_then(|r| r.get::<i32, _>(0))
            == Some(1);
        if !exists {
            return Ok(Vec::new());
        }
        Ok(self
            .client
            .simple_query("SELECT UserId, Type, Name, Domain, Sid FROM dbo.Users")
            .await?
            .into_first_result()
            .await?
            .iter()
            .map(|r| RocketUser {
                id: r.get::<Uuid, _>(0).unwrap_or_default(),
                user_type: r.get::<i32, _>(1).unwrap_or(-1),
                name: r.get::<&str, _>(2).unwrap_or_default().to_string(),
                domain: r.get::<&str, _>(3).unwrap_or_default().to_string(),
                sid: r.get::<&str, _>(4).unwrap_or_default().to_string(),
            })
            .collect())
    }

    /// Registrerar (eller hittar) användaren i `Users` via Rockets procedur `UserGetId`, med samma
    /// argument som Rocket-klienten skickar vid inloggning (`SqlDataAccessor.InitializeUser`), och
    /// returnerar dess `UserId`. Rocket gör detta vid varje inloggning; Remotish gör det först när
    /// ett privat objekt ska skapas och ingen rad finns.
    pub async fn ensure_user(&mut self, name: &str, domain: &str, user_type: i32, sid: &str) -> Result<RocketUser> {
        let rows = self
            .client
            .query(
                "EXEC dbo.UserGetId @Name = @P1, @Domain = @P2, @Type = @P3, @Sid = @P4, @ExtraTag = N''",
                &[&name, &domain, &user_type, &sid],
            )
            .await?
            .into_results()
            .await?;
        let id = rows
            .iter()
            .flatten()
            .find_map(|r| r.try_get::<Uuid, _>(0).ok().flatten())
            .ok_or_else(|| SqlError::Rocket("UserGetId gav inget användar-id".into()))?;
        Ok(RocketUser { id, user_type, name: name.into(), domain: domain.into(), sid: sid.into() })
    }

    /// Poster ur Rockets `Logs` av en typ (`LogTypes`), nyast först, via Rockets procedur `LogsGet`
    /// (utan filter) som Rockets loggvyer. Saknas proceduren läses tabellen direkt.
    pub async fn logs(&mut self, log_type: i32, limit: usize) -> Result<Vec<LogEntry>> {
        let has_proc = self
            .client
            .simple_query("SELECT COUNT(*) FROM sys.procedures WHERE name = 'LogsGet'")
            .await?
            .into_first_result()
            .await?
            .first()
            .and_then(|r| r.get::<i32, _>(0))
            == Some(1);
        let sets = if has_proc {
            // Datumgränserna utanför 1850–5000 betyder "inget filter" i proceduren.
            self.client
                .query(
                    "EXEC dbo.LogsGet @LogType = @P1, @ItemId = '00000000-0000-0000-0000-000000000000',                      @WhereDateStart = '1800-01-01', @WhereDateEnd = '9999-12-31', @WhereItemName = N'', @WhereUsername = N'', @WhereComputer = N''",
                    &[&log_type],
                )
                .await?
                .into_results()
                .await?
        } else {
            self.client
                .query("SELECT * FROM dbo.Logs WHERE LogType = @P1 ORDER BY Timestamp DESC", &[&log_type])
                .await?
                .into_results()
                .await?
        };
        let Some(rows) = sets.into_iter().next() else { return Ok(Vec::new()) };
        Ok(rows
            .iter()
            .take(limit)
            .map(|r| LogEntry {
                id: r.try_get::<Uuid, _>("LogId").ok().flatten().unwrap_or_default(),
                log_type: r.try_get::<i32, _>("LogType").ok().flatten().unwrap_or(log_type),
                timestamp: r
                    .try_get::<chrono::NaiveDateTime, _>("Timestamp")
                    .ok()
                    .flatten()
                    .map(|t| t.and_utc().to_rfc3339())
                    .unwrap_or_default(),
                username: r.try_get::<&str, _>("Username").ok().flatten().unwrap_or_default().to_string(),
                item_name: r.try_get::<&str, _>("ItemName").ok().flatten().unwrap_or_default().to_string(),
                item_id: r.try_get::<Uuid, _>("ItemId").ok().flatten().unwrap_or_default(),
                computer: r.try_get::<&str, _>("Computer").ok().flatten().unwrap_or_default().to_string(),
                details: r.try_get::<&str, _>("Details").ok().flatten().unwrap_or_default().to_string(),
            })
            .collect())
    }

    /// Skapar eller uppdaterar en säkerhetsgrupp via Rockets `SecurityGroupSet`. Administrators
    /// skrivs aldrig till tabellen, precis som Rocket-klienten (`DataAccessor.SecurityGroupSet`).
    pub async fn set_security_group(&mut self, g: &SecurityGroup) -> Result<()> {
        if g.id == ids::ADMINISTRATORS_GROUP {
            return Ok(());
        }
        self.client
            .execute(
                "EXEC dbo.SecurityGroupSet @GroupId = @P1, @Groupname = @P2, @Description = @P3, @ExtraTag = N''",
                &[&g.id, &g.name.as_str(), &g.description.as_str()],
            )
            .await?;
        Ok(())
    }

    /// Lägger till en medlem via Rockets `SecurityGroupUsersAdd`.
    pub async fn add_group_member(&mut self, m: &GroupMember) -> Result<()> {
        self.client
            .execute(
                "DECLARE @Id uniqueidentifier; EXEC dbo.SecurityGroupUsersAdd @Id = @Id OUTPUT, @GroupId = @P1, @Username = @P2, @Domain = @P3, @Sid = @P4, @UserType = @P5",
                &[&m.group_id, &m.username.as_str(), &m.domain.as_str(), &m.sid.as_str(), &m.user_type.code()],
            )
            .await?;
        Ok(())
    }

    /// Sätter en grupps behörigheter på ett objekt som Rocket-klienten gör
    /// (`DataAccessor.SecurityIdentsOfGroupSet`): procedurerna `SecurityIdentsOfGroupSet` (ersätter
    /// gruppens tidigare behörigheter där) och `PropertiesUsageSet` för säkerhetsblocket med
    /// användning 0, så att objektet får egna behörigheter i stället för att ärva. Administrators
    /// tilldelas aldrig (Rocket hoppar över gruppen).
    pub async fn set_item_idents(&mut self, item: Uuid, group: Uuid, idents: &[&str]) -> Result<()> {
        if group == ids::ADMINISTRATORS_GROUP {
            return Ok(());
        }
        // Proceduren lägger bara in värden som följs av ett kommatecken.
        let list: String = idents.iter().map(|i| format!("{i},")).collect();
        self.client
            .execute("EXEC dbo.SecurityIdentsOfGroupSet @ItemId = @P1, @GroupId = @P2, @Idents = @P3", &[&item, &group, &list.as_str()])
            .await?;
        self.set_security_usage(item, security::USAGE_OWN).await
    }

    /// Sätter en grupps globala behörigheter (t.ex. `QuickConnect`, `MoveItems`, `ExportImport`) som
    /// Rocket-klienten: samma procedurer som för ett objekt, med det globala säkerhetsobjektets id
    /// `Guid.Empty` (`DataAccessor.GlobalSecurityBaseItem`, `SecurityAssignmentsGetAll`).
    pub async fn set_global_idents(&mut self, group: Uuid, idents: &[&str]) -> Result<()> {
        self.set_item_idents(security::GLOBAL_SECURITY_ITEM, group, idents).await
    }

    /// Sätter säkerhetsblockets gemensamma användning för ett objekt via Rockets `PropertiesUsageSet`
    /// (`security::USAGE_OWN` = egna behörigheter, `security::USAGE_INHERIT` = ärv från föräldern).
    pub async fn set_security_usage(&mut self, item: Uuid, usage: i32) -> Result<()> {
        self.client
            .execute(
                "EXEC dbo.PropertiesUsageSet @ItemId = @P1, @UserId = @P2, @RolePropertyId = @P3, @Usage = @P4",
                &[&item, &Uuid::nil(), &security::BASE_SECURITY, &usage],
            )
            .await?;
        Ok(())
    }

    /// Kör ett SQL-skript (flera satser). Används för administration och tester.
    pub async fn execute_script(&mut self, sql: &str) -> Result<()> {
        self.client.simple_query(sql).await?.into_results().await?;
        Ok(())
    }

    /// Loggar en anslutning i Rockets historik (`LogTypes.History = 2`) via Rockets `LogsAdd`,
    /// så att den syns under Rockets Logs → History. Saknas proceduren görs inget.
    pub async fn log_history(&mut self, item_id: Uuid, item_name: &str, username: &str, computer: &str, details: &str) -> Result<()> {
        self.log_add(2, item_id, item_name, username, computer, details).await
    }

    /// En post i Rockets `Logs` med Rockets procedur `LogsAdd` (`LogTypes`: 1 ändringslogg, 2
    /// anslutningshistorik …). Saknas proceduren (äldre databas) skrivs inget.
    pub async fn log_add(&mut self, log_type: i32, item_id: Uuid, item_name: &str, username: &str, computer: &str, details: &str) -> Result<()> {
        let exists = self
            .client
            .simple_query("SELECT COUNT(*) FROM sys.procedures WHERE name = 'LogsAdd'")
            .await?
            .into_first_result()
            .await?
            .first()
            .and_then(|r| r.get::<i32, _>(0))
            == Some(1);
        if !exists {
            return Ok(());
        }
        self.client
            .execute(
                "EXEC dbo.LogsAdd @LogId = @P1, @LogType = @P7, @Username = @P2, @ItemName = @P3, @Computer = @P4, @ItemId = @P5, @Details = @P6",
                &[&Uuid::nil(), &username, &item_name, &computer, &item_id, &details, &log_type],
            )
            .await?;
        Ok(())
    }

    /// Finns Rockets `ItemState` (tabellen och procedurerna, sedan 2024 Patch 12)?
    pub async fn item_state_supported(&mut self) -> Result<bool> {
        Ok(self
            .client
            .simple_query("SELECT COUNT(*) FROM sys.objects WHERE name IN ('ItemState', 'ItemStateGet', 'ItemStateSet', 'ItemStateRemove')")
            .await?
            .into_first_result()
            .await?
            .first()
            .and_then(|r| r.get::<i32, _>(0))
            == Some(4))
    }

    /// Alla rader i Rockets `ItemState` via `ItemStateGet` med `Guid.Empty` (som
    /// `DataAccessor.ItemStateRefreshAll`). Tider är UTC.
    pub async fn item_states(&mut self) -> Result<Vec<ItemState>> {
        let rows = self.client.query("EXEC dbo.ItemStateGet @ItemId = @P1", &[&Uuid::nil()]).await?.into_first_result().await?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                let state_type = StateType::from_code(r.try_get::<i32, _>("StateType").ok().flatten()?)?;
                // `datetime` har 1/300 s; avrundat till millisekunder som SqlClient (Rocket) läser det.
                let time = |c: &str| r.try_get::<chrono::NaiveDateTime, _>(c).ok().flatten().map(|t| round_ms(t).and_utc());
                Some(ItemState {
                    item_id: r.try_get::<Uuid, _>("ItemId").ok().flatten()?,
                    state_type,
                    start: time("StartTime").unwrap_or_default(),
                    end: time("EndTime").unwrap_or_else(remotish_core::item_state::end_of_time),
                    user_id: r.try_get::<Uuid, _>("UserId").ok().flatten().unwrap_or_default(),
                    comment: r.try_get::<&str, _>("Comment").ok().flatten().unwrap_or_default().to_string(),
                    auto_checkin: r.try_get::<bool, _>("AutoCheckin").ok().flatten().unwrap_or(false),
                    extra_tag: r.try_get::<&str, _>("ExtraTag").ok().flatten().unwrap_or_default().to_string(),
                })
            })
            .collect())
    }

    /// Skriver en rad med Rockets `ItemStateSet` (uppdaterar raden för objektet och typen, eller
    /// lägger till den).
    pub async fn item_state_set(&mut self, s: &ItemState) -> Result<()> {
        let start = s.start.naive_utc();
        let end = s.end.naive_utc();
        self.client
            .execute(
                "EXEC dbo.ItemStateSet @ItemId = @P1, @StateType = @P2, @UserId = @P3, @StartTime = @P4, @EndTime = @P5, @Comment = @P6, @AutoCheckin = @P7, @ExtraTag = @P8",
                &[&s.item_id, &s.state_type.code(), &s.user_id, &start, &end, &s.comment.as_str(), &s.auto_checkin, &s.extra_tag.as_str()],
            )
            .await?;
        Ok(())
    }

    /// Tar bort objektets rader med Rockets `ItemStateRemove`.
    pub async fn item_state_remove(&mut self, item_id: Uuid) -> Result<()> {
        self.client.execute("EXEC dbo.ItemStateRemove @ItemId = @P1", &[&item_id]).await?;
        Ok(())
    }

    /// Kör en fråga och returnerar varje rad som text med `|` mellan kolumnerna.
    /// Används för diagnostik och tester (t.ex. för att läsa via Rockets egna procedurer).
    pub async fn query_strings(&mut self, sql: &str) -> Result<Vec<String>> {
        use tiberius::ColumnData as C;
        let rows = self.client.simple_query(sql).await?.into_first_result().await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|cell| match cell {
                        C::Guid(Some(g)) => g.to_string(),
                        C::String(Some(s)) => s.into_owned(),
                        C::I32(Some(n)) => n.to_string(),
                        C::I64(Some(n)) => n.to_string(),
                        C::I16(Some(n)) => n.to_string(),
                        C::U8(Some(n)) => n.to_string(),
                        C::Bit(Some(b)) => u8::from(b).to_string(),
                        C::Binary(Some(b)) => format!("<{} byte>", b.len()),
                        _ => String::new(),
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect())
    }

    /// Kör ett skript med `GO`-avgränsade batchar, som SQL Server Management Studio och Rocket gör.
    pub async fn execute_batches(&mut self, sql: &str) -> Result<()> {
        for batch in split_batches(sql) {
            self.execute_script(&batch).await?;
        }
        Ok(())
    }

    /// Finns Rockets stored procedures i databasen? Då skriver Remotish via dem, så att Rockets
    /// egna regler gäller (t.ex. att `BaseItemRemove` även rensar ordning, sortering, roller och länkar).
    async fn has_rocket_procedures(&mut self) -> Result<bool> {
        let rows = self
            .client
            .simple_query("SELECT COUNT(*) FROM sys.procedures WHERE name IN ('BaseItemSet', 'BaseItemRemove', 'PropertiesSet')")
            .await?
            .into_first_result()
            .await?;
        Ok(rows.first().and_then(|r| r.get::<i32, _>(0)) == Some(3))
    }

    /// Tillämpar ändringar i Rockets tabeller i en transaktion. Rockets egna egenskapsblock som
    /// Remotish inte förstår lämnas orörda, utom när objektet tas bort.
    pub async fn apply(&mut self, changes: &[Change]) -> Result<()> {
        self.client.simple_query("SET XACT_ABORT ON; BEGIN TRANSACTION").await?.into_results().await?;
        self.client.set_in_transaction(true);
        let result = self.apply_inner(changes).await;
        // Bröts anslutningen under transaktionen har servern redan rullat tillbaka den; då finns
        // inget att avsluta, och nästa anrop öppnar en ny anslutning.
        let lost = result.as_ref().is_err_and(conn::is_connection_lost);
        if !lost {
            let end = if result.is_ok() { "COMMIT TRANSACTION" } else { "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION" };
            let ended = self.client.simple_query(end).await;
            self.client.set_in_transaction(false);
            ended?.into_results().await?;
        }
        self.client.set_in_transaction(false);
        result
    }

    async fn apply_inner(&mut self, changes: &[Change]) -> Result<()> {
        if self.has_rocket_procedures().await? {
            return self.apply_via_procedures(changes).await;
        }
        for change in changes {
            match change {
                Change::UpsertItem(i) => {
                    let node_type = i.node_type.guid();
                    self.client
                        .execute(
                            "UPDATE dbo.Items SET ParentItemId = @P3, NodeTypeId = @P4, Text = @P5, Description = @P6,
                                    ImageId = @P7, ExternalId = @P8, Private = @P9
                              WHERE ItemId = @P1 AND UserId = @P2;
                             IF @@ROWCOUNT = 0
                               INSERT INTO dbo.Items (ItemId, UserId, ParentItemId, NodeTypeId, Text, Description, ImageId, ExternalId, Private)
                               VALUES (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9);",
                            &[
                                &i.id,
                                &i.user_id,
                                &i.parent_id,
                                &node_type,
                                &i.text.as_str(),
                                &i.description.as_deref(),
                                &i.image_id,
                                &i.external_id.as_deref(),
                                &i.private,
                            ],
                        )
                        .await?;
                }
                Change::DeleteItem { id, user_id } => {
                    self.client
                        .execute("DELETE FROM dbo.Items WHERE ItemId = @P1 AND UserId = @P2", &[id, user_id])
                        .await?;
                }
                Change::UpsertProperty(p) => {
                    self.client
                        .execute(
                            "UPDATE dbo.ItemProperties SET Data = @P4 WHERE ItemId = @P1 AND UserId = @P2 AND RolePropertyId = @P3;
                             IF @@ROWCOUNT = 0
                               INSERT INTO dbo.ItemProperties (ItemId, UserId, RolePropertyId, Data) VALUES (@P1, @P2, @P3, @P4);",
                            &[&p.item_id, &p.user_id, &p.role_property_id, &p.data.as_str()],
                        )
                        .await?;
                }
                Change::DeleteProperties { item_id } => {
                    self.client
                        .execute(
                            "DELETE FROM dbo.ItemProperties WHERE ItemId = @P1; DELETE FROM dbo.ItemPropertiesUsage WHERE ItemId = @P1;",
                            &[item_id],
                        )
                        .await?;
                }
                Change::ChangeItemUser { id, from, to } => {
                    self.client.execute("UPDATE dbo.Items SET UserId = @P3 WHERE ItemId = @P1 AND UserId = @P2", &[id, from, to]).await?;
                }
                Change::UpsertUsage(u) => {
                    self.client
                        .execute(
                            "UPDATE dbo.ItemPropertiesUsage SET Usage = @P4 WHERE ItemId = @P1 AND UserId = @P2 AND RolePropertyId = @P3;
                             IF @@ROWCOUNT = 0
                               INSERT INTO dbo.ItemPropertiesUsage (ItemId, UserId, RolePropertyId, Usage) VALUES (@P1, @P2, @P3, @P4);",
                            &[&u.item_id, &u.user_id, &u.role_property_id, &u.usage],
                        )
                        .await?;
                }
                Change::DeleteUsage { item_id, user_id, role_property_id } => {
                    self.client
                        .execute("DELETE FROM dbo.ItemPropertiesUsage WHERE ItemId = @P1 AND UserId = @P2 AND RolePropertyId = @P3", &[item_id, user_id, role_property_id])
                        .await?;
                }
                Change::DeleteProperty { item_id, user_id, role_property_id } => {
                    self.client
                        .execute("DELETE FROM dbo.ItemProperties WHERE ItemId = @P1 AND UserId = @P2 AND RolePropertyId = @P3", &[item_id, user_id, role_property_id])
                        .await?;
                }
                Change::AddRole(r) => {
                    self.client
                        .execute(
                            "IF NOT EXISTS (SELECT 1 FROM dbo.ItemRoles WHERE ItemId = @P1 AND RoleId = @P2) INSERT INTO dbo.ItemRoles (ItemId, RoleId) VALUES (@P1, @P2)",
                            &[&r.item_id, &r.role_id],
                        )
                        .await?;
                }
                Change::RemoveRole(r) => {
                    self.client.execute("DELETE FROM dbo.ItemRoles WHERE ItemId = @P1 AND RoleId = @P2", &[&r.item_id, &r.role_id]).await?;
                }
            }
        }
        Ok(())
    }

    /// Skriver via Rockets stored procedures (samma anrop som Rocket själv gör).
    async fn apply_via_procedures(&mut self, changes: &[Change]) -> Result<()> {
        for change in changes {
            match change {
                Change::UpsertItem(i) => {
                    let node_type = i.node_type.guid();
                    self.client
                        .execute(
                            "EXEC dbo.BaseItemSet @ItemId = @P1, @ParentItemId = @P2, @UserId = @P3, @Text = @P4, @NodeTypeId = @P5,
                                  @Description = @P6, @ExternalId = @P7, @ImageId = @P8, @Private = @P9",
                            &[
                                &i.id,
                                &i.parent_id,
                                &i.user_id,
                                &i.text.as_str(),
                                &node_type,
                                &i.description.as_deref(),
                                &i.external_id.as_deref(),
                                &i.image_id,
                                &i.private,
                            ],
                        )
                        .await?;
                }
                Change::DeleteItem { id, .. } => {
                    self.client.execute("EXEC dbo.BaseItemRemove @ItemId = @P1", &[id]).await?;
                }
                Change::UpsertProperty(p) => {
                    self.client
                        .execute(
                            "EXEC dbo.PropertiesSet @ItemId = @P1, @UserId = @P2, @RolePropertyId = @P3, @Data = @P4",
                            &[&p.item_id, &p.user_id, &p.role_property_id, &p.data.as_str()],
                        )
                        .await?;
                    // Rockets ConnectionProperties är bara standard (`PropertiesAllowedUsageTypes.Default`),
                    // så bara det delade blocket speglas.
                    if p.role_property_id == REMOTISH_CONNECTION_BLOCK
                        && p.user_id.is_nil()
                        && let Ok(settings) = serde_json::from_str::<remotish_core::ConnectionSettings>(&p.data)
                    {
                        self.sync_rocket_connection_block(p.item_id, p.user_id, &settings).await?;
                    }
                }
                Change::UpsertUsage(u) => {
                    self.client
                        .execute(
                            "EXEC dbo.PropertiesUsageSet @ItemId = @P1, @UserId = @P2, @RolePropertyId = @P3, @Usage = @P4",
                            &[&u.item_id, &u.user_id, &u.role_property_id, &u.usage],
                        )
                        .await?;
                }
                Change::DeleteUsage { item_id, user_id, role_property_id } => {
                    self.client
                        .execute("EXEC dbo.PropertiesUsageRemove @ItemId = @P1, @UserId = @P2, @RolePropertyId = @P3", &[item_id, user_id, role_property_id])
                        .await?;
                }
                Change::DeleteProperty { item_id, user_id, role_property_id } => {
                    self.client
                        .execute("EXEC dbo.PropertiesRemove @ItemId = @P1, @UserId = @P2, @RolePropertyId = @P3", &[item_id, user_id, role_property_id])
                        .await?;
                }
                Change::AddRole(r) => {
                    self.client.execute("EXEC dbo.BaseItemRolesAdd @ItemId = @P1, @RoleId = @P2", &[&r.item_id, &r.role_id]).await?;
                }
                Change::RemoveRole(r) => {
                    self.client.execute("EXEC dbo.BaseItemRolesRemove @ItemId = @P1, @RoleId = @P2", &[&r.item_id, &r.role_id]).await?;
                }
                // Rockets BaseItemSet uppdaterar på enbart ItemId och sätter UserId, så den följande
                // UpsertItem byter ägaren precis som när Rocket gör ett privat objekt delat.
                Change::ChangeItemUser { .. } => {}
                Change::DeleteProperties { item_id } => {
                    // BaseItemRemove tar redan bort blocken; detta täcker block utan objekt.
                    self.client
                        .execute(
                            "DELETE FROM dbo.ItemProperties WHERE ItemId = @P1; DELETE FROM dbo.ItemPropertiesUsage WHERE ItemId = @P1;",
                            &[item_id],
                        )
                        .await?;
                }
            }
        }
        Ok(())
    }
}

impl RocketSqlStore {
    /// Skriver Rockets `ConnectionProperties` så att Rocket visar samma värd och protokoll.
    /// Befintliga Rocket-fält bevaras; block i äldre XML-format lämnas orörda.
    async fn sync_rocket_connection_block(&mut self, item: Uuid, user: Uuid, s: &remotish_core::ConnectionSettings) -> Result<()> {
        let rows = self
            .client
            .query(
                "SELECT Data FROM dbo.ItemProperties WHERE ItemId = @P1 AND UserId = @P2 AND RolePropertyId = @P3",
                &[&item, &user, &rocket_blocks::CONNECTION_PROPERTIES],
            )
            .await?
            .into_first_result()
            .await?;
        let existing = rows.first().and_then(|r| r.get::<&str, _>(0)).map(str::to_string);
        if let Some(data) = rocket_blocks::merge_connection_properties(existing.as_deref(), s) {
            self.client
                .execute(
                    "EXEC dbo.PropertiesSet @ItemId = @P1, @UserId = @P2, @RolePropertyId = @P3, @Data = @P4",
                    &[&item, &user, &rocket_blocks::CONNECTION_PROPERTIES, &data.as_str()],
                )
                .await?;
        }
        Ok(())
    }
}

/// Om en anslutning har både Remotish-block och Rockets `ConnectionProperties` och de skiljer sig
/// (någon har ändrat den i Rocket) gäller Rockets värd, port och protokoll.
pub fn reconcile_with_rocket(snapshot: &mut Snapshot) {
    let rocket: std::collections::HashMap<(Uuid, Uuid), remotish_core::ConnectionSummary> = snapshot
        .properties
        .iter()
        .filter(|p| p.role_property_id == rocket_blocks::CONNECTION_PROPERTIES)
        .map(|p| ((p.item_id, p.user_id), summary::summarize(std::iter::once(p))))
        .collect();
    let rocket_cp: std::collections::HashMap<(Uuid, Uuid), serde_json::Map<String, serde_json::Value>> = snapshot
        .properties
        .iter()
        .filter(|p| p.role_property_id == rocket_blocks::CONNECTION_PROPERTIES)
        .filter_map(|p| Some(((p.item_id, p.user_id), remotish_core::rocket_native::decode(&p.data)?)))
        .collect();
    for block in snapshot.properties.iter_mut().filter(|p| p.role_property_id == REMOTISH_CONNECTION_BLOCK) {
        let Some(r) = rocket.get(&(block.item_id, block.user_id)) else { continue };
        let Ok(mut s) = serde_json::from_str::<remotish_core::ConnectionSettings>(&block.data) else { continue };
        let Some(host) = r.host.clone() else { continue };
        let changed = host != s.host || (r.port.is_some() && r.port != s.port) || r.protocol.is_some_and(|p| p != s.protocol);
        if r.pre_start_app != s.pre_start_app || r.post_start_app != s.post_start_app {
            s.pre_start_app = r.pre_start_app;
            s.post_start_app = r.post_start_app;
            if let Ok(json) = serde_json::to_string(&s) {
                block.data = json;
            }
        }
        // IP- och MAC-adress och egna fält finns bara i Rockets `ConnectionProperties` (Remotish skriver
        // dem dit vid varje sparning); Rockets värden gäller, även för äldre Remotish-block utan fälten.
        if let Some(cp) = rocket_cp.get(&(block.item_id, block.user_id)) {
            let mut x = s.clone();
            remotish_core::rocket_native::apply_connection_extras(cp, &mut x);
            if x != s {
                s = x;
                if let Ok(json) = serde_json::to_string(&s) {
                    block.data = json;
                }
            }
        }
        if changed {
            s.host = host;
            if r.port.is_some() {
                s.port = r.port;
            }
            if let Some(p) = r.protocol {
                s.protocol = p;
            }
            if let Ok(json) = serde_json::to_string(&s) {
                block.data = json;
            }
        }
    }
}

/// Avrundar till närmaste millisekund (SQL Servers `datetime` lagrar 1/300 s; SqlClient avrundar).
fn round_ms(t: chrono::NaiveDateTime) -> chrono::NaiveDateTime {
    use chrono::Timelike;
    let ns = t.nanosecond() as i64;
    let rounded = (ns + 500_000) / 1_000_000 * 1_000_000;
    t + chrono::Duration::nanoseconds(rounded - ns)
}

/// Delar ett skript i batchar vid rader som bara innehåller `GO` (skiftlägesokänsligt).
pub fn split_batches(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in sql.lines() {
        if line.trim().eq_ignore_ascii_case("go") {
            if !current.trim().is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.clear();
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn item_from_row(r: &Row) -> Item {
    Item {
        id: r.get::<Uuid, _>(0).unwrap_or_default(),
        parent_id: r.get::<Uuid, _>(1).unwrap_or_default(),
        user_id: r.get::<Uuid, _>(2).unwrap_or_default(),
        node_type: NodeType::from_guid(r.get::<Uuid, _>(3).unwrap_or_default()),
        text: r.get::<&str, _>(4).unwrap_or_default().to_string(),
        description: r.get::<&str, _>(5).filter(|s| !s.is_empty()).map(str::to_string),
        image_id: r.get::<Uuid, _>(6).filter(|u| !u.is_nil()),
        external_id: r.get::<&str, _>(7).filter(|s| !s.is_empty()).map(str::to_string),
        private: r.get::<bool, _>(8).unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn splits_on_go_lines_only() {
        let b = super::split_batches("USE [x]\nGO\nCREATE TABLE GOODS (a int)\n  go  \nEXEC Initialize\nGO");
        assert_eq!(b, vec!["USE [x]\n", "CREATE TABLE GOODS (a int)\n", "EXEC Initialize\n"]);
    }
}
