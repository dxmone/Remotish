//! Objektstatus ("Item Status Tracking": check-out/check-in och "ansluten av"):
//!
//! * **Inställningen** `LockStatusSettings` ligger i blocket [`LOCK_STATUS_SETTINGS`]
//!   (`NodeRolePropertyIds.EnvironmentSettings_LockStatus`) på det globala inställningsobjektet.
//!   Standardvärden: `ActionOnLocked` = Blocked (2), `ActionOnConnected` = Warning (1), resten av/0.
//!   Utan `ActivateTracking` görs ingenting.
//! * **Raderna** finns i tabellen `ItemState` (`ItemId`, `StateType`, `StartTime`, `EndTime`,
//!   `UserId`, `Comment`, `AutoCheckin`, `ExtraTag`; nyckel `ItemId` + `StateType`) och skrivs med
//!   procedurerna `ItemStateSet`/`ItemStateRemove` (`Start` = nu i UTC,
//!   `End` = `DateTime.MaxValue`, `UserId` = den inloggade, `ExtraTag` = `"Client:" + datornamn` när
//!   `LogClientInfo` är satt). `ItemStateTypes`: Connected 0, Checkout 1, CheckoutAndConnected 2.
//!   Filmiljöformatet har ingen sådan tabell, så där sparas inga rader.
//! * **Check-Out/Check-In**: se [`toggle`], [`checkout_plan`] och [`checkin_plan`]. Dialogen visar
//!   ägaren, start (nu), "Reason" och "Auto Check in on next disconnect"; med
//!   `RequireCommentOnCheckout` är OK avstängt tills en kommentar skrivits. Bara kommentaren och
//!   `AutoCheckin` används (`ItemStateSet` sätter själv start och slut).
//! * **Menyn**: se [`menu`].
//! * **Anslutning**: se [`connect_check`] och [`after_connect`]; **frånkoppling**: se
//!   [`on_disconnect`].
//! * **Trädet**: se [`state_text`].
//!
//! Historikposterna skrivs med [`crate::rocket_log::history_details`].

use crate::rocket_log::ConnectionAction;
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::{Uuid, uuid};

/// Blocket `NodeRolePropertyIds.EnvironmentSettings_LockStatus` i det kompatibla formatet.
pub const LOCK_STATUS_SETTINGS: Uuid = uuid!("4099EFED-24A9-40F9-AFD1-AF7662025A5F");

/// Värdena i `ItemState.StateType` (`None` = -1 används bara i minnet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StateType {
    Connected,
    Checkout,
    CheckoutAndConnected,
}

impl StateType {
    pub fn code(self) -> i32 {
        match self {
            StateType::Connected => 0,
            StateType::Checkout => 1,
            StateType::CheckoutAndConnected => 2,
        }
    }

    pub fn from_code(c: i32) -> Option<Self> {
        match c {
            0 => Some(StateType::Connected),
            1 => Some(StateType::Checkout),
            2 => Some(StateType::CheckoutAndConnected),
            _ => None,
        }
    }

    /// Utcheckad (med eller utan anslutning).
    pub fn locked(self) -> bool {
        matches!(self, StateType::Checkout | StateType::CheckoutAndConnected)
    }
}

/// En rad i tabellen `ItemState`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemState {
    pub item_id: Uuid,
    pub state_type: StateType,
    /// `StartTime` (UTC).
    pub start: DateTime<Utc>,
    /// `EndTime` (UTC); formatet har alltid `DateTime.MaxValue` här, se [`end_of_time`].
    pub end: DateTime<Utc>,
    pub user_id: Uuid,
    pub comment: String,
    pub auto_checkin: bool,
    pub extra_tag: String,
}

/// `DateTime.MaxValue` som den hamnar i SQL Servers `datetime` (avrundat till 1/300 s).
pub fn end_of_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(9999, 12, 31, 23, 59, 59).single().expect("giltigt datum") + chrono::Duration::milliseconds(997)
}

/// `LockStatusSettings.ActionOncOonnect` (fältnamnet stavas så i formatet): vad som händer när någon annan har objektet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LockAction {
    Nothing,
    Warning,
    Blocked,
}

impl LockAction {
    pub fn from_code(c: i64) -> Self {
        match c {
            1 => LockAction::Warning,
            2 => LockAction::Blocked,
            _ => LockAction::Nothing,
        }
    }

    pub fn code(self) -> i32 {
        match self {
            LockAction::Nothing => 0,
            LockAction::Warning => 1,
            LockAction::Blocked => 2,
        }
    }
}

/// Miljöinställningen `LockStatusSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockStatusSettings {
    pub activate_tracking: bool,
    pub override_navigation_image: bool,
    pub require_comment_on_checkout: bool,
    pub log_client_info: bool,
    /// Utcheckat av någon annan (`ActionOnLocked`, standard Blocked).
    pub action_on_locked: LockAction,
    /// Anslutet av någon annan (`ActionOnConnected`, standard Warning).
    pub action_on_connected: LockAction,
    /// Minuter mellan uppdateringar av raderna (`RefreshInterval`, 0 = av).
    pub refresh_interval: i32,
    /// Bilden för objekt som någon annan checkat ut (`ImageIdLockedByOthers`, standard `Connection_Forbidden`).
    pub image_locked_by_others: Uuid,
    /// Bilden för objekt som jag checkat ut (`ImageIdLockedByCurrent`, standard `Connection_CheckedOut`).
    pub image_locked_by_current: Uuid,
    /// Bilden för objekt som någon annan anslutit (`ImageIdConnectedByOthers`, standard `Connection_OtherUser`).
    pub image_connected_by_others: Uuid,
}

impl Default for LockStatusSettings {
    fn default() -> Self {
        Self {
            activate_tracking: false,
            override_navigation_image: false,
            require_comment_on_checkout: false,
            log_client_info: false,
            action_on_locked: LockAction::Blocked,
            action_on_connected: LockAction::Warning,
            refresh_interval: 0,
            image_locked_by_others: crate::rocket_sync::images::CONNECTION_FORBIDDEN,
            image_locked_by_current: crate::rocket_sync::images::CONNECTION_CHECKED_OUT,
            image_connected_by_others: crate::rocket_sync::images::CONNECTION_OTHER_USER,
        }
    }
}

/// Läser blocket [`LOCK_STATUS_SETTINGS`] (base64-JSON eller äldre XML); saknade fält får
/// standardvärdena.
pub fn lock_status_settings(data: Option<&str>) -> LockStatusSettings {
    use crate::security::{rocket_setting_flag, rocket_setting_value};
    let mut s = LockStatusSettings::default();
    let Some(data) = data else { return s };
    let num = |name: &str| -> Option<i64> {
        match rocket_setting_value(data, name)? {
            serde_json::Value::Number(n) => n.as_i64(),
            serde_json::Value::String(t) => t.trim().parse().ok().or_else(|| match t.trim() {
                "Nothing" => Some(0),
                "Warning" => Some(1),
                "Blocked" => Some(2),
                _ => None,
            }),
            _ => None,
        }
    };
    if let Some(b) = rocket_setting_flag(data, "ActivateTracking") {
        s.activate_tracking = b;
    }
    if let Some(b) = rocket_setting_flag(data, "OverrideNavigationImage") {
        s.override_navigation_image = b;
    }
    if let Some(b) = rocket_setting_flag(data, "RequireCommentOnCheckout") {
        s.require_comment_on_checkout = b;
    }
    if let Some(b) = rocket_setting_flag(data, "LogClientInfo") {
        s.log_client_info = b;
    }
    if let Some(n) = num("ActionOnLocked") {
        s.action_on_locked = LockAction::from_code(n);
    }
    if let Some(n) = num("ActionOnConnected") {
        s.action_on_connected = LockAction::from_code(n);
    }
    if let Some(n) = num("RefreshInterval") {
        s.refresh_interval = n as i32;
    }
    let image = |name: &str| rocket_setting_value(data, name).and_then(|v| v.as_str().and_then(|t| Uuid::parse_str(t.trim()).ok()));
    if let Some(i) = image("ImageIdLockedByOthers") {
        s.image_locked_by_others = i;
    }
    if let Some(i) = image("ImageIdLockedByCurrent") {
        s.image_locked_by_current = i;
    }
    if let Some(i) = image("ImageIdConnectedByOthers") {
        s.image_connected_by_others = i;
    }
    s
}

/// Timern för objektstatusen: bara med `ActivateTracking` och `RefreshInterval` > 0, intervallet
/// `RefreshInterval × 1000 × 60` ms. Annars läses raderna bara när miljön öppnas.
pub fn refresh_interval_ms(s: &LockStatusSettings) -> Option<u64> {
    (s.activate_tracking && s.refresh_interval > 0).then(|| s.refresh_interval as u64 * 60_000)
}

/// Bilden för noden: min Connected/CheckoutAndConnected →
/// `Connection_Connected`; min Checkout → `ImageIdLockedByCurrent`; annans Checkout →
/// `ImageIdLockedByOthers`; annans Connected/CheckoutAndConnected → `ImageIdConnectedByOthers`. Den
/// ersätter nodens egen bild bara med `OverrideNavigationImage`.
pub fn state_image(settings: &LockStatusSettings, state: &ItemState, me: Uuid) -> Uuid {
    let mine = state.user_id == me;
    match (state.state_type, mine) {
        (StateType::Connected | StateType::CheckoutAndConnected, true) => crate::rocket_sync::images::CONNECTION_CONNECTED,
        (StateType::Checkout, true) => settings.image_locked_by_current,
        (StateType::Checkout, false) => settings.image_locked_by_others,
        (StateType::Connected | StateType::CheckoutAndConnected, false) => settings.image_connected_by_others,
    }
}

/// Namnet på en av de fasta statusbilderna för webbvyn ("custom" för andra bilder).
pub fn image_name(id: Uuid) -> &'static str {
    use crate::rocket_sync::images as im;
    match id {
        i if i == im::CONNECTION_CONNECTED => "connected",
        i if i == im::CONNECTION_FORBIDDEN => "forbidden",
        i if i == im::CONNECTION_CHECKED_OUT => "checkedOut",
        i if i == im::CONNECTION_OTHER_USER => "otherUser",
        _ => "custom",
    }
}

/// Blocket i det lagrade formatet (base64-JSON med formatets fältnamn), t.ex. för tester och inställningar.
pub fn encode_lock_status_settings(s: &LockStatusSettings) -> String {
    use base64::Engine as _;
    let v = serde_json::json!({
        "ActivateTracking": s.activate_tracking,
        "OverrideNavigationImage": s.override_navigation_image,
        "RequireCommentOnCheckout": s.require_comment_on_checkout,
        "LogClientInfo": s.log_client_info,
        "ImageIdLockedByOthers": s.image_locked_by_others.to_string(),
        "ImageIdLockedByCurrent": s.image_locked_by_current.to_string(),
        "ImageIdConnectedByOthers": s.image_connected_by_others.to_string(),
        "ActionOnLocked": s.action_on_locked.code(),
        "ActionOnConnected": s.action_on_connected.code(),
        "RefreshInterval": s.refresh_interval,
    });
    base64::engine::general_purpose::STANDARD.encode(v.to_string())
}

/// En ny rad som proceduren `ItemStateSet(item, type, comment, autoCheckin)` skriver den.
pub fn new_state(item: Uuid, state_type: StateType, user: Uuid, comment: &str, auto_checkin: bool, settings: &LockStatusSettings, machine: &str) -> ItemState {
    ItemState {
        item_id: item,
        state_type,
        start: Utc::now(),
        end: end_of_time(),
        user_id: user,
        comment: comment.to_string(),
        auto_checkin,
        extra_tag: if settings.log_client_info { format!("Client:{machine}") } else { String::new() },
    }
}

/// Vad som ska göras med objektets rad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// `ItemStateSet` med typ, kommentar och `AutoCheckin`.
    Set { state_type: StateType, comment: String, auto_checkin: bool },
    /// `ItemStateRemove` (tar bort objektets alla rader).
    Remove,
}

/// En post i anslutningshistoriken: åtgärd och kommentar.
pub type History = (ConnectionAction, String);

/// Utfallet av menyvalet "Check-Out"/"Check-In" (`ButtonItemCheckoutConnection_Click`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Toggle {
    /// Ingen rad eller bara min anslutning: dialogen visas och sedan [`checkout_plan`].
    CheckOut,
    /// Min utcheckning: [`checkin_plan`] utan dialog.
    CheckIn,
    /// Någon annans rad och jag är administratör: frågan `ResetCheckoutByAdmin`, sedan
    /// [`Plan::Remove`] och historiken (Checkin, "Reset by Administrator").
    AdminReset,
    /// Någon annans rad: `AlreadyConnectedLockedByOther`, inget görs.
    Denied,
}

pub fn toggle(state: Option<&ItemState>, me: Uuid, admin: bool) -> Toggle {
    match state {
        Some(s) if s.user_id != me => {
            if admin {
                Toggle::AdminReset
            } else {
                Toggle::Denied
            }
        }
        Some(s) if s.state_type != StateType::Connected => Toggle::CheckIn,
        _ => Toggle::CheckOut,
    }
}

/// Check-Out efter dialogen: utan rad blir det Checkout, med min anslutning CheckoutAndConnected.
pub fn checkout_plan(state: Option<&ItemState>, comment: &str, auto_checkin: bool) -> (Plan, History) {
    let state_type = match state.map(|s| s.state_type) {
        Some(StateType::Connected) => StateType::CheckoutAndConnected,
        _ => StateType::Checkout,
    };
    (Plan::Set { state_type, comment: comment.to_string(), auto_checkin }, (ConnectionAction::Checkout, comment.to_string()))
}

/// Check-In: CheckoutAndConnected blir Connected (utan kommentar), Checkout tas bort.
pub fn checkin_plan(state: &ItemState) -> (Plan, History) {
    let plan = match state.state_type {
        StateType::CheckoutAndConnected => Plan::Set { state_type: StateType::Connected, comment: String::new(), auto_checkin: false },
        _ => Plan::Remove,
    };
    (plan, (ConnectionAction::Checkin, String::new()))
}

/// Raden efter en lyckad anslutning: min utcheckning blir
/// CheckoutAndConnected med samma kommentar, annars Connected.
pub fn after_connect(state: Option<&ItemState>) -> Plan {
    match state {
        Some(s) if s.state_type == StateType::Checkout => Plan::Set { state_type: StateType::CheckoutAndConnected, comment: s.comment.clone(), auto_checkin: s.auto_checkin },
        _ => Plan::Set { state_type: StateType::Connected, comment: String::new(), auto_checkin: false },
    }
}

/// Raden när anslutningen kopplas från: CheckoutAndConnected med `AutoCheckin` checkas in
/// (historik "Auto Check In"), utan blir den Checkout utan kommentar; Connected tas bort.
pub fn on_disconnect(state: Option<&ItemState>) -> Option<(Plan, Option<History>)> {
    let s = state?;
    match s.state_type {
        StateType::CheckoutAndConnected if s.auto_checkin => Some((Plan::Remove, Some((ConnectionAction::Checkin, "Auto Check In".into())))),
        StateType::CheckoutAndConnected => Some((Plan::Set { state_type: StateType::Checkout, comment: String::new(), auto_checkin: false }, None)),
        StateType::Connected => Some((Plan::Remove, None)),
        StateType::Checkout => None,
    }
}

/// Kontrollen före en anslutning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectCheck {
    Allow,
    /// Frågan "Do you really want to connect?" (`…ByOtherUser_Continue`).
    Warn(String),
    /// Avbrutet (`…ByOtherUser_Abort`).
    Block(String),
}

/// Före anslutning: med `ActivateTracking` och en rad som någon annan äger avgör
/// `ActionOnLocked` (utcheckad) respektive `ActionOnConnected` (ansluten) vad som händer.
pub fn connect_check(settings: &LockStatusSettings, state: Option<&ItemState>, me: Uuid, item_name: &str, owner: &str) -> ConnectCheck {
    let Some(s) = state.filter(|s| settings.activate_tracking && s.user_id != me) else { return ConnectCheck::Allow };
    let (action, abort, ask) = if s.state_type.locked() {
        (
            settings.action_on_locked,
            format!("Anslutningen ”{item_name}” är utcheckad exklusivt för användaren ”{owner}”. Anslutningen avbröts."),
            format!("Anslutningen ”{item_name}” är utcheckad exklusivt för användaren ”{owner}”. Vill du verkligen ansluta?"),
        )
    } else {
        (
            settings.action_on_connected,
            format!("Anslutningen ”{item_name}” är redan ansluten av användaren ”{owner}”. Anslutningen avbröts."),
            format!("Anslutningen ”{item_name}” är redan ansluten av användaren ”{owner}”. Vill du verkligen ansluta?"),
        )
    };
    match action {
        LockAction::Blocked => ConnectCheck::Block(abort),
        LockAction::Warning => ConnectCheck::Warn(ask),
        LockAction::Nothing => ConnectCheck::Allow,
    }
}

/// Menyvalets text (`MenuItem_CheckOut`, `MenuItem_CheckIn`, `MenuItem_ResetCheckOut`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MenuLabel {
    CheckOut,
    CheckIn,
    ResetCheckOut,
}

/// Menyvalen för en anslutning när spårningen är på.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckMenu {
    pub label: MenuLabel,
    pub enabled: bool,
    /// "Återställ ansluten" (`buttonItemResetItemState`, `MenuItem_ResetConnected`): bara när raden
    /// är min Connected och anslutningen inte är öppen här.
    pub reset_visible: bool,
}

pub fn menu(state: Option<&ItemState>, me: Uuid, admin: bool, open_here: bool) -> CheckMenu {
    let (label, enabled) = match state {
        None => (MenuLabel::CheckOut, true),
        Some(s) if s.user_id == me => {
            if s.state_type.locked() {
                (MenuLabel::CheckIn, true)
            } else {
                (MenuLabel::CheckOut, true)
            }
        }
        Some(_) if admin => (MenuLabel::ResetCheckOut, true),
        Some(_) => (MenuLabel::CheckOut, false),
    };
    let reset_visible = state.is_some_and(|s| s.user_id == me && s.state_type == StateType::Connected && !open_here);
    CheckMenu { label, enabled, reset_visible }
}

/// Texten i trädet (`GetItemStateInfo`, resurssträngarna `ItemState_*`).
pub fn state_text(state: &ItemState, me: Uuid, owner: &str) -> String {
    let mine = state.user_id == me;
    match (state.state_type, mine) {
        (StateType::Connected, true) => "Ansluten".into(),
        (StateType::Connected, false) => format!("Ansluten av {owner}"),
        (StateType::Checkout, true) => "Utcheckad".into(),
        (StateType::Checkout, false) => format!("Utcheckad av {owner}"),
        (StateType::CheckoutAndConnected, true) => "Utcheckad och ansluten".into(),
        (StateType::CheckoutAndConnected, false) => format!("Utcheckad och ansluten av {owner}"),
    }
}

/// Visningsnamnet för en rad i tabellen `Users`: `namn@domän` (bara namnet utan domän),
/// "???" när användaren saknas.
pub fn display_name(users: &[crate::security::RocketUser], id: Uuid) -> String {
    match users.iter().find(|u| u.id == id) {
        Some(u) if u.domain.is_empty() => u.name.clone(),
        Some(u) => format!("{}@{}", u.name, u.domain),
        None => "???".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `RefreshInterval` (minuter) och `OverrideNavigationImage` med de fasta statusbilderna.
    #[test]
    fn refresh_interval_and_images() {
        let off = LockStatusSettings { refresh_interval: 5, ..Default::default() };
        assert_eq!(refresh_interval_ms(&off), None, "bara med ActivateTracking");
        let on = LockStatusSettings { activate_tracking: true, refresh_interval: 5, ..Default::default() };
        assert_eq!(refresh_interval_ms(&on), Some(300_000));
        assert_eq!(refresh_interval_ms(&LockStatusSettings { activate_tracking: true, ..Default::default() }), None, "0 = ingen timer");
        let d = LockStatusSettings::default();
        let st = |t: StateType, u: Uuid| ItemState { item_id: Uuid::nil(), state_type: t, start: Utc::now(), end: end_of_time(), user_id: u, comment: String::new(), auto_checkin: false, extra_tag: String::new() };
        assert_eq!(image_name(state_image(&d, &st(StateType::Connected, ME), ME)), "connected");
        assert_eq!(image_name(state_image(&d, &st(StateType::CheckoutAndConnected, ME), ME)), "connected");
        assert_eq!(image_name(state_image(&d, &st(StateType::Checkout, ME), ME)), "checkedOut");
        assert_eq!(image_name(state_image(&d, &st(StateType::Checkout, OTHER), ME)), "forbidden");
        assert_eq!(image_name(state_image(&d, &st(StateType::Connected, OTHER), ME)), "otherUser");
        assert_eq!(image_name(state_image(&d, &st(StateType::CheckoutAndConnected, OTHER), ME)), "otherUser");
        // Egna bildval i blocket.
        use base64::Engine as _;
        let custom = Uuid::from_u128(7);
        let block = base64::engine::general_purpose::STANDARD.encode(format!(r#"{{"ActivateTracking":true,"OverrideNavigationImage":true,"ImageIdLockedByOthers":"{custom}","RefreshInterval":2}}"#));
        let s = lock_status_settings(Some(&block));
        assert!(s.override_navigation_image);
        assert_eq!((s.image_locked_by_others, s.image_locked_by_current, refresh_interval_ms(&s)), (custom, crate::rocket_sync::images::CONNECTION_CHECKED_OUT, Some(120_000)));
        assert_eq!(image_name(state_image(&s, &st(StateType::Checkout, OTHER), ME)), "custom");
        assert_eq!(lock_status_settings(Some(&encode_lock_status_settings(&s))), s);
    }

    const ME: Uuid = uuid!("11111111-1111-1111-1111-111111111111");
    const OTHER: Uuid = uuid!("22222222-2222-2222-2222-222222222222");

    fn st(t: StateType, user: Uuid) -> ItemState {
        ItemState { item_id: Uuid::nil(), state_type: t, start: Utc::now(), end: end_of_time(), user_id: user, comment: "underhåll".into(), auto_checkin: true, extra_tag: String::new() }
    }

    /// `LockStatusSettings`-konstruktorn och blocket (JSON och XML).
    #[test]
    fn settings_defaults_and_block() {
        let d = lock_status_settings(None);
        assert_eq!((d.activate_tracking, d.action_on_locked, d.action_on_connected), (false, LockAction::Blocked, LockAction::Warning));
        let s = LockStatusSettings { activate_tracking: true, require_comment_on_checkout: true, log_client_info: true, action_on_locked: LockAction::Warning, action_on_connected: LockAction::Nothing, refresh_interval: 5, ..Default::default() };
        assert_eq!(lock_status_settings(Some(&encode_lock_status_settings(&s))), s);
        let xml = "<LockStatusSettings><ActivateTracking>true</ActivateTracking><ActionOnLocked>Warning</ActionOnLocked></LockStatusSettings>";
        let x = lock_status_settings(Some(xml));
        assert_eq!((x.activate_tracking, x.action_on_locked, x.action_on_connected), (true, LockAction::Warning, LockAction::Warning));
    }

    /// `ItemStateSet`: start nu, slut `DateTime.MaxValue`, `ExtraTag` bara med `LogClientInfo`.
    #[test]
    fn new_state_like_item_state_set() {
        let mut s = LockStatusSettings::default();
        let r = new_state(OTHER, StateType::Checkout, ME, "x", true, &s, "PC1");
        assert_eq!((r.end, r.extra_tag.as_str(), r.user_id), (end_of_time(), "", ME));
        assert!((Utc::now() - r.start).num_seconds() < 5);
        s.log_client_info = true;
        assert_eq!(new_state(OTHER, StateType::Connected, ME, "", false, &s, "PC1").extra_tag, "Client:PC1");
        assert_eq!(end_of_time().to_rfc3339(), "9999-12-31T23:59:59.997+00:00");
    }

    /// `ButtonItemCheckoutConnection_Click` med alla utgångslägen.
    #[test]
    fn toggle_and_plans() {
        assert_eq!(toggle(None, ME, false), Toggle::CheckOut);
        assert_eq!(toggle(Some(&st(StateType::Connected, ME)), ME, false), Toggle::CheckOut);
        assert_eq!(toggle(Some(&st(StateType::Checkout, ME)), ME, false), Toggle::CheckIn);
        assert_eq!(toggle(Some(&st(StateType::CheckoutAndConnected, ME)), ME, false), Toggle::CheckIn);
        assert_eq!(toggle(Some(&st(StateType::Connected, OTHER)), ME, false), Toggle::Denied);
        assert_eq!(toggle(Some(&st(StateType::Checkout, OTHER)), ME, true), Toggle::AdminReset);

        let (p, h) = checkout_plan(None, "patch", true);
        assert_eq!(p, Plan::Set { state_type: StateType::Checkout, comment: "patch".into(), auto_checkin: true });
        assert_eq!(h, (ConnectionAction::Checkout, "patch".into()));
        let (p, _) = checkout_plan(Some(&st(StateType::Connected, ME)), "", false);
        assert_eq!(p, Plan::Set { state_type: StateType::CheckoutAndConnected, comment: String::new(), auto_checkin: false });
        let (p, h) = checkin_plan(&st(StateType::Checkout, ME));
        assert_eq!((p, h.0), (Plan::Remove, ConnectionAction::Checkin));
        let (p, _) = checkin_plan(&st(StateType::CheckoutAndConnected, ME));
        assert_eq!(p, Plan::Set { state_type: StateType::Connected, comment: String::new(), auto_checkin: false });
    }

    /// Anslutning och frånkoppling.
    #[test]
    fn connect_and_disconnect() {
        assert_eq!(after_connect(None), Plan::Set { state_type: StateType::Connected, comment: String::new(), auto_checkin: false });
        assert_eq!(after_connect(Some(&st(StateType::Checkout, ME))), Plan::Set { state_type: StateType::CheckoutAndConnected, comment: "underhåll".into(), auto_checkin: true });
        assert_eq!(on_disconnect(Some(&st(StateType::CheckoutAndConnected, ME))), Some((Plan::Remove, Some((ConnectionAction::Checkin, "Auto Check In".into())))));
        let mut no_auto = st(StateType::CheckoutAndConnected, ME);
        no_auto.auto_checkin = false;
        assert_eq!(on_disconnect(Some(&no_auto)), Some((Plan::Set { state_type: StateType::Checkout, comment: String::new(), auto_checkin: false }, None)));
        assert_eq!(on_disconnect(Some(&st(StateType::Connected, ME))), Some((Plan::Remove, None)));
        assert_eq!(on_disconnect(Some(&st(StateType::Checkout, ME))), None);
        assert_eq!(on_disconnect(None), None);

        let on = LockStatusSettings { activate_tracking: true, ..Default::default() };
        assert_eq!(connect_check(&on, None, ME, "srv", "x"), ConnectCheck::Allow);
        assert_eq!(connect_check(&on, Some(&st(StateType::Checkout, ME)), ME, "srv", "x"), ConnectCheck::Allow, "min egen rad");
        assert!(matches!(connect_check(&on, Some(&st(StateType::Checkout, OTHER)), ME, "srv", "kalle@corp"), ConnectCheck::Block(m) if m.contains("utcheckad") && m.contains("kalle@corp")));
        assert!(matches!(connect_check(&on, Some(&st(StateType::Connected, OTHER)), ME, "srv", "k"), ConnectCheck::Warn(m) if m.contains("redan ansluten")));
        let off = LockStatusSettings::default();
        assert_eq!(connect_check(&off, Some(&st(StateType::Checkout, OTHER)), ME, "srv", "k"), ConnectCheck::Allow, "utan spårning");
        let nothing = LockStatusSettings { activate_tracking: true, action_on_locked: LockAction::Nothing, ..Default::default() };
        assert_eq!(connect_check(&nothing, Some(&st(StateType::CheckoutAndConnected, OTHER)), ME, "srv", "k"), ConnectCheck::Allow);
    }

    /// Menyns text och val.
    #[test]
    fn menu_entries() {
        assert_eq!(menu(None, ME, false, false), CheckMenu { label: MenuLabel::CheckOut, enabled: true, reset_visible: false });
        assert_eq!(menu(Some(&st(StateType::Connected, ME)), ME, false, false), CheckMenu { label: MenuLabel::CheckOut, enabled: true, reset_visible: true });
        assert!(!menu(Some(&st(StateType::Connected, ME)), ME, false, true).reset_visible, "öppen här");
        assert_eq!(menu(Some(&st(StateType::CheckoutAndConnected, ME)), ME, false, false).label, MenuLabel::CheckIn);
        assert_eq!(menu(Some(&st(StateType::Checkout, OTHER)), ME, true, false), CheckMenu { label: MenuLabel::ResetCheckOut, enabled: true, reset_visible: false });
        assert_eq!(menu(Some(&st(StateType::Checkout, OTHER)), ME, false, false), CheckMenu { label: MenuLabel::CheckOut, enabled: false, reset_visible: false });
        assert_eq!(state_text(&st(StateType::Checkout, OTHER), ME, "kalle@corp"), "Utcheckad av kalle@corp");
        assert_eq!(state_text(&st(StateType::CheckoutAndConnected, ME), ME, ""), "Utcheckad och ansluten");
        let users = vec![crate::security::RocketUser { id: OTHER, user_type: 0, name: "kalle".into(), domain: "CORP".into(), sid: String::new() }];
        assert_eq!(display_name(&users, OTHER), "kalle@CORP");
        assert_eq!(display_name(&users, ME), "???");
    }
}
