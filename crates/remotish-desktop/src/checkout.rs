//! Objektstatus i Rocket-databaser (kompatibilitet): Check-Out/Check-In, "ansluten av" och kontrollen
//! före en anslutning (se `remotish_core::item_state` för reglerna).
//!
//! Remotish håller raderna i minnet (lästa när miljön öppnas och när webbvyn ber om det,
//! `item_states_refresh`) och skriver med databasens procedurer `ItemStateSet`/
//! `ItemStateRemove`. Historikposterna (`ConnectionActionTypes` Checkout/Checkin) skrivs med `LogsAdd`
//! i Rockets format. Allt gäller bara när miljöinställningen `LockStatusSettings.ActivateTracking` är
//! satt och databasen har tabellen `ItemState`; Rockets filmiljöer sparar ingen objektstatus.
//!
//! Rockets `ItemStateSet` uppdaterar bara en befintlig rad med **samma** typ när objektet redan har en
//! rad (`UPDATE … WHERE ItemId = @ItemId and StateType = @StateType` efter `count(*) … WHERE ItemId`),
//! så en övergång mellan typer (t.ex. Checkout → CheckoutAndConnected) ändrar inte databasen, bara
//! raden i minnet. Remotish anropar samma procedur och får samma resultat i databasen
//! (fastställt med `rocket_item_state_sql`).

use crate::commands::Shared;
use crate::controller::{Backend, Controller};
use remotish_core::item_state::{self as is, CheckMenu, ConnectCheck, ItemState, LockStatusSettings, Plan, Toggle};
use remotish_core::rocket_log::{self, ConnectionAction};
use remotish_core::security::Rights;
use serde::Serialize;
use tauri::State;
use uuid::Uuid;

type R<T> = Result<T, String>;

/// Prefix i felet när en anslutning kräver ett ja från användaren (`ActionOnLocked`/`ActionOnConnected`
/// = Warning): `LÅST-VARNING:<id>|<fråga>`. Webbvyn frågar och anropar `item_state_accept`.
pub const LOCK_WARNING: &str = "LÅST-VARNING:";

/// Objektstatusen som trädet visar (`TreeListBuilder.GetItemStateInfo`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemStateDto {
    pub state: is::StateType,
    pub mine: bool,
    pub owner: String,
    pub text: String,
    pub comment: String,
    /// Starttiden (RFC 3339, UTC).
    pub start: String,
    /// Rockets statusbild (`connected`, `forbidden`, `checkedOut`, `otherUser`, `custom`).
    pub image: &'static str,
    /// `OverrideNavigationImage`: statusbilden ersätter nodens egen bild.
    pub override_image: bool,
}

/// Underlaget för dialogen `ConnectionCheckOutDialog`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutInfo {
    pub name: String,
    /// Vad menyvalet gör nu: dialogen (`checkOut`), checka in, administratörens återställning
    /// eller nekat.
    pub action: &'static str,
    pub owner: String,
    pub start: String,
    pub require_comment: bool,
    /// Frågan eller meddelandet för `adminReset`/`denied`.
    pub message: Option<String>,
}

impl Controller {
    /// Miljöns `LockStatusSettings` (bara i en öppen Rocket-databas; annars av).
    pub fn lock_settings(&self) -> LockStatusSettings {
        match self.backend {
            Backend::RocketSql { .. } => self.snapshot.lock_status_settings(),
            _ => LockStatusSettings::default(),
        }
    }

    /// Är Rockets objektstatus på (inställningen och tabellen finns)?
    pub fn tracking(&self) -> bool {
        self.item_state_supported && self.lock_settings().activate_tracking
    }

    /// Administratör i miljön (medlem i Administrators, eller behörigheterna avstängda).
    fn is_admin(&self) -> bool {
        matches!(self.guard().global(), Rights::Admin | Rights::Unrestricted)
    }

    /// Visningsnamnet för en användare i databasens `Users`.
    pub fn owner_name(&self, user: Uuid) -> String {
        is::display_name(&self.snapshot.security.users, user)
    }

    /// Den inloggades `ConsoleUser.DisplayName` (`namn@domän`).
    fn my_display_name(&self) -> String {
        let me = self.user_id();
        if self.snapshot.security.users.iter().any(|u| u.id == me) {
            return self.owner_name(me);
        }
        let (name, domain, _, _) = crate::rights::rocket_login_identity(&crate::rights::current_user(&self.snapshot));
        if domain.is_empty() { name } else { format!("{name}@{domain}") }
    }

    /// Anslutningen bakom en nod (favoriter pekar på sitt mål).
    fn state_target(&self, id: Uuid) -> Uuid {
        self.snapshot.resolve_link(id).unwrap_or(id)
    }

    pub fn item_state(&self, id: Uuid) -> Option<&ItemState> {
        self.item_states.get(&self.state_target(id))
    }

    /// Öppna (inte frånkopplade) sessioner för anslutningen.
    pub fn open_sessions_of(&self, conn: Uuid) -> usize {
        self.terminals.values().filter(|t| t.connection == Some(conn) && !t.closed).count()
            + self.remotes.sessions.values().filter(|r| r.connection == Some(conn) && !r.closed).count()
            + self.extras.sftp.tabs.values().filter(|t| t.connection == Some(conn) && !t.closed).count()
    }

    /// Statusen i trädet (bara när spårningen är på).
    pub fn item_state_dto(&self, id: Uuid) -> Option<ItemStateDto> {
        if !self.tracking() {
            return None;
        }
        let s = self.item_state(id)?;
        let me = self.user_id();
        let owner = self.owner_name(s.user_id);
        let settings = self.lock_settings();
        Some(ItemStateDto {
            state: s.state_type,
            mine: s.user_id == me,
            text: is::state_text(s, me, &owner),
            owner,
            comment: s.comment.clone(),
            start: s.start.to_rfc3339(),
            image: is::image_name(is::state_image(&settings, s, me)),
            override_image: settings.override_navigation_image,
        })
    }

    /// Menyvalen "Checka ut/Checka in/Återställ" för en anslutning (bara när spårningen är på).
    pub fn check_menu(&self, id: Uuid) -> Option<CheckMenu> {
        if !self.tracking() {
            return None;
        }
        let target = self.state_target(id);
        Some(is::menu(self.item_states.get(&target), self.user_id(), self.is_admin(), self.open_sessions_of(target) > 0))
    }

    /// `ConnectionManager.Connect`: utcheckad/ansluten av någon annan stoppar eller kräver ett ja.
    pub fn check_item_state_before_connect(&mut self, id: Uuid, name: &str) -> R<()> {
        if !self.tracking() {
            return Ok(());
        }
        let state = self.item_states.get(&id).cloned();
        let owner = state.as_ref().map(|s| self.owner_name(s.user_id)).unwrap_or_default();
        match is::connect_check(&self.lock_settings(), state.as_ref(), self.user_id(), name, &owner) {
            ConnectCheck::Allow => Ok(()),
            ConnectCheck::Block(m) => Err(m),
            ConnectCheck::Warn(m) => {
                if self.lock_ack.remove(&id) {
                    Ok(())
                } else {
                    Err(format!("{LOCK_WARNING}{id}|{m}"))
                }
            }
        }
    }

    /// Efter en lyckad anslutning: min utcheckning blir CheckoutAndConnected, annars Connected.
    pub fn item_state_connected(&mut self, id: Uuid) {
        if !self.tracking() || self.user_id().is_nil() {
            return;
        }
        let plan = is::after_connect(self.item_states.get(&id));
        self.apply_state_plan(id, plan, None);
    }

    /// När den sista öppna sessionen för anslutningen kopplas från (`SetLockStateOnDisconnect`).
    pub fn connection_closed(&mut self, conn: Uuid) {
        if !self.tracking() || self.open_sessions_of(conn) > 0 {
            return;
        }
        if let Some((plan, history)) = is::on_disconnect(self.item_states.get(&conn)) {
            self.apply_state_plan(conn, plan, history);
        }
    }

    /// Uppdaterar raden i minnet och skriver den med Rockets procedurer (och historiken).
    fn apply_state_plan(&mut self, id: Uuid, plan: Plan, history: Option<is::History>) {
        let Backend::RocketSql { store, .. } = &self.backend else { return };
        let store = store.clone();
        let settings = self.lock_settings();
        let machine = std::env::var("COMPUTERNAME").unwrap_or_default();
        let row = match &plan {
            Plan::Set { state_type, comment, auto_checkin } => {
                let r = is::new_state(id, *state_type, self.user_id(), comment, *auto_checkin, &settings, &machine);
                self.item_states.insert(id, r.clone());
                Some(r)
            }
            Plan::Remove => {
                self.item_states.remove(&id);
                None
            }
        };
        let log = history.map(|(action, comment)| self.history_row(id, action, &comment));
        let app = self.app.clone();
        self.runtime.spawn(async move {
            let mut s = store.lock().await;
            let r = match &row {
                Some(r) => s.item_state_set(r).await,
                None => s.item_state_remove(id).await,
            };
            if let Err(e) = r {
                use tauri::Emitter;
                let _ = app.emit("status", format!("Kunde inte skriva objektstatusen i Rocket-databasen: {e}"));
            }
            if let Some((name, user, computer, details)) = log {
                let _ = s.log_add(rocket_log::LOG_HISTORY, id, &name, &user, &computer, &details).await;
            }
        });
        self.tree_changed();
    }

    /// En historikpost i Rockets loggformat (anslutningshistorik med protokollet Default).
    fn history_row(&self, id: Uuid, action: ConnectionAction, comment: &str) -> (String, String, String, String) {
        let name = self.snapshot.item(id).map(|i| i.text.clone()).unwrap_or_default();
        let destination = self.effective_settings(id).map(|s| s.host).unwrap_or_default();
        let details = rocket_log::history_details(action, &self.my_display_name(), &destination, "", comment);
        (name, std::env::var("USERNAME").unwrap_or_default(), std::env::var("COMPUTERNAME").unwrap_or_default(), details)
    }

    fn checkout_target(&self, id: Uuid) -> R<(Uuid, String)> {
        if !self.tracking() {
            return Err("Objektstatus (check-out/check-in) är inte aktiverad i miljön (miljöinställningen LockStatusSettings.ActivateTracking).".into());
        }
        let (conn, name) = self.readable_connection(id, "checka ut")?;
        Ok((conn, name))
    }

    pub fn checkout_info(&self, id: Uuid) -> R<CheckoutInfo> {
        let (conn, name) = self.checkout_target(id)?;
        let state = self.item_states.get(&conn);
        let owner = state.map(|s| self.owner_name(s.user_id)).unwrap_or_default();
        let (action, message) = match is::toggle(state, self.user_id(), self.is_admin()) {
            Toggle::CheckOut => ("checkOut", None),
            Toggle::CheckIn => ("checkIn", None),
            Toggle::AdminReset => ("adminReset", Some(format!("”{name}” är utcheckad/ansluten av användaren ”{owner}”. Vill du verkligen återställa objektets status?"))),
            Toggle::Denied => ("denied", Some(format!("Anslutningen ”{name}” är redan låst eller ansluten av en annan användare."))),
        };
        Ok(CheckoutInfo {
            name,
            action,
            owner: if action == "checkOut" { self.my_display_name() } else { owner },
            start: chrono::Utc::now().to_rfc3339(),
            require_comment: self.lock_settings().require_comment_on_checkout,
            message,
        })
    }

    /// Menyvalet "Checka ut"/"Checka in"/"Återställ utcheckning" (`ButtonItemCheckoutConnection_Click`).
    /// `comment`/`auto_checkin` kommer ur dialogen vid utcheckning. Returnerar den nya statusens text.
    pub fn check_toggle(&mut self, id: Uuid, comment: Option<String>, auto_checkin: bool) -> R<String> {
        let (conn, name) = self.checkout_target(id)?;
        let me = self.rocket_user_id()?;
        let state = self.item_states.get(&conn).cloned();
        let (plan, history) = match is::toggle(state.as_ref(), me, self.is_admin()) {
            Toggle::Denied => return Err(format!("Anslutningen ”{name}” är redan låst eller ansluten av en annan användare.")),
            Toggle::AdminReset => (Plan::Remove, (ConnectionAction::Checkin, "Reset by Administrator".to_string())),
            Toggle::CheckIn => is::checkin_plan(state.as_ref().expect("raden finns")),
            Toggle::CheckOut => {
                let comment = comment.unwrap_or_default();
                if self.lock_settings().require_comment_on_checkout && comment.trim().is_empty() {
                    return Err("Skriv en anledning – miljön kräver en kommentar vid utcheckning (miljöinställningen RequireCommentOnCheckout).".into());
                }
                is::checkout_plan(state.as_ref(), comment.trim(), auto_checkin)
            }
        };
        self.apply_state_plan(conn, plan, Some(history));
        let text = self.item_state_dto(conn).map(|d| d.text).unwrap_or_else(|| "Incheckad".into());
        self.set_status(format!("{name}: {text}"));
        Ok(text)
    }

    /// "Återställ ansluten" (`ButtonItemResetItemState_Click`): min kvarglömda Connected-rad tas bort
    /// (historik None, "Reset").
    pub fn reset_item_state(&mut self, id: Uuid) -> R<()> {
        let (conn, name) = self.checkout_target(id)?;
        let me = self.user_id();
        match self.item_states.get(&conn) {
            Some(s) if s.user_id == me => {}
            _ => return Err(format!("”{name}” har ingen egen status att återställa.")),
        }
        self.apply_state_plan(conn, Plan::Remove, Some((ConnectionAction::None, "Reset".into())));
        Ok(())
    }
}

/// Läser tabellen `ItemState` på nytt. Returnerar om
/// spårningen är på; trädet uppdateras när något ändrats.
#[tauri::command]
pub async fn item_states_refresh(state: State<'_, Shared>) -> R<bool> {
    let store = {
        let c = state.lock();
        match &c.backend {
            Backend::RocketSql { store, .. } => store.clone(),
            _ => return Ok(false),
        }
    };
    let (supported, rows) = {
        let mut s = store.lock().await;
        let supported = s.item_state_supported().await.map_err(|e| e.to_string())?;
        let rows = if supported { s.item_states().await.map_err(|e| e.to_string())? } else { Vec::new() };
        (supported, rows)
    };
    let mut c = state.lock();
    let map: std::collections::HashMap<Uuid, ItemState> = rows.into_iter().map(|r| (r.item_id, r)).collect();
    let changed = c.item_state_supported != supported || c.item_states != map;
    c.item_state_supported = supported;
    c.item_states = map;
    if changed {
        c.tree_changed();
    }
    Ok(c.tracking())
}

/// Miljöns intervall för objektstatusen i millisekunder (`RefreshInterval` minuter; `null` = ingen timer,
/// raderna läses bara när miljön öppnas).
#[tauri::command]
pub fn item_state_refresh_interval(state: State<Shared>) -> Option<u64> {
    let c = state.lock();
    if !c.item_state_supported {
        return None;
    }
    is::refresh_interval_ms(&c.lock_settings())
}

#[tauri::command]
pub fn item_checkout_info(state: State<Shared>, id: Uuid) -> R<CheckoutInfo> {
    state.lock().checkout_info(id)
}

#[tauri::command]
pub fn item_check_toggle(state: State<Shared>, id: Uuid, comment: Option<String>, auto_checkin: Option<bool>) -> R<String> {
    state.lock().check_toggle(id, comment, auto_checkin.unwrap_or(false))
}

#[tauri::command]
pub fn item_state_reset(state: State<Shared>, id: Uuid) -> R<()> {
    state.lock().reset_item_state(id)
}

/// Användaren svarade ja på "Vill du verkligen ansluta?": nästa anslutning till objektet släpps igenom.
#[tauri::command]
pub fn item_state_accept(state: State<Shared>, id: Uuid) {
    state.lock().lock_ack.insert(id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_warning_format() {
        let id = Uuid::from_u128(5);
        let e = format!("{LOCK_WARNING}{id}|Vill du verkligen ansluta?");
        let rest = e.strip_prefix(LOCK_WARNING).unwrap();
        let (i, m) = rest.split_once('|').unwrap();
        assert_eq!((Uuid::parse_str(i).unwrap(), m), (id, "Vill du verkligen ansluta?"));
    }
}
