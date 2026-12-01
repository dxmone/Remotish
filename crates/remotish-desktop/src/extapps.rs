//! Externa program ("Ext. Applications"): körs fristående från trädet eller före/efter en
//! anslutning med anslutningens variabler (`%ComputerName%`, `%Name%`, `%CUSTOM_…%` …). Här finns
//! också historikloggen för anslutningar i en Rocket-databas (kompatibilitet).

use crate::commands::Shared;
use crate::controller::{Backend, Controller};
use remotish_core::extapp::{ExtraVariables, VariableContext, launch_with};
use remotish_core::{ConnectionSettings, Item, NodeType};
use tauri::{Emitter, State};
use uuid::Uuid;

impl Controller {
    /// Startar ett externt program fristående (utan anslutningsvariabler).
    pub fn run_app(&mut self, id: Uuid) -> Result<String, String> {
        let item = self.snapshot.item(id).cloned().ok_or("Programmet finns inte")?;
        if item.node_type != NodeType::Application {
            return Err("Objektet är inget externt program".into());
        }
        let vars = self.snapshot.variables();
        let ctx = VariableContext {
            name: &item.text,
            description: item.description.as_deref().unwrap_or(""),
            external_id: item.external_id.as_deref().unwrap_or(""),
            settings: None,
            password: None,
            custom: Some(&vars),
        };
        self.launch_app(id, &ctx, &ExtraVariables::default())
    }

    /// Startar ett externt program för en anslutning (före/efter) med anslutningens variabler.
    pub fn run_app_for(&mut self, app: Uuid, conn: &Item, settings: &ConnectionSettings, password: Option<&str>) -> Result<String, String> {
        let vars = self.snapshot.variables();
        let ctx = VariableContext {
            name: &conn.text,
            description: conn.description.as_deref().unwrap_or(""),
            external_id: conn.external_id.as_deref().unwrap_or(""),
            settings: Some(settings),
            password,
            custom: Some(&vars),
        };
        let extra = self.extra_variables(Some(conn.id), settings);
        self.launch_app(app, &ctx, &extra)
    }

    fn launch_app(&mut self, id: Uuid, ctx: &VariableContext, extra: &ExtraVariables) -> Result<String, String> {
        let name = self.snapshot.item(id).map(|i| i.text.clone()).unwrap_or_default();
        let s = self.snapshot.ext_app_settings(id).ok_or_else(|| format!("Programmet {name} saknar inställningar"))?;
        let r = match launch_with(&s, ctx, extra) {
            Ok(Some(code)) => Ok(format!("{name} avslutades ({code})")),
            Ok(None) => Ok(format!("Startade {name}")),
            Err(e) => Err(format!("Kunde inte starta {name}: {e}")),
        };
        match &r {
            Ok(m) | Err(m) => self.set_status(m.clone()),
        }
        r
    }

    /// Program före anslutningen. Ett fel stoppar inte anslutningen men visas i statusraden.
    pub fn before_connect(&mut self, connection: Option<Uuid>, settings: &ConnectionSettings, password: Option<&str>) -> Option<Item> {
        let item = connection.and_then(|id| self.snapshot.item(id).cloned())?;
        if let Some(app) = settings.pre_start_app {
            let _ = self.run_app_for(app, &item, settings, password);
        }
        self.log_connection(item.id, &item.text, settings);
        Some(item)
    }

    /// Om anslutningens program före anslutning ska vänta tills det avslutats.
    pub fn pre_start_waits(&self, settings: &ConnectionSettings) -> bool {
        settings.pre_start_app.and_then(|a| self.snapshot.ext_app_settings(a)).is_some_and(|s| s.wait_for_exit)
    }

    /// Kör programmet före anslutningen i en bakgrundstråd och startar sessionen när det avslutats
    /// (eller dess maxtid gått ut). Kontrollern är olåst under tiden.
    pub fn launch_after_waiting_app(&mut self, title: String, settings: ConnectionSettings, password: Option<String>, connection: Option<Uuid>) -> Result<(), String> {
        let app_id = settings.pre_start_app.ok_or("inget program före anslutningen")?;
        let app_settings = self.snapshot.ext_app_settings(app_id).ok_or("Programmet före anslutningen saknar inställningar")?;
        let app_name = self.snapshot.item(app_id).map(|i| i.text.clone()).unwrap_or_default();
        let item = connection.and_then(|id| self.snapshot.item(id).cloned());
        if let Some(item) = &item {
            self.log_connection(item.id, &item.text, &settings);
        }
        let vars = self.snapshot.variables();
        let extra = self.extra_variables(connection, &settings);
        let this = self.this.clone();
        let place = self.launch_place;
        self.set_status(format!("Väntar på {app_name} innan anslutningen…"));
        std::thread::Builder::new()
            .name("remotish-prestart".into())
            .spawn(move || {
                let (name, description, external_id) = item
                    .as_ref()
                    .map(|i| (i.text.clone(), i.description.clone().unwrap_or_default(), i.external_id.clone().unwrap_or_default()))
                    .unwrap_or_else(|| (title.clone(), String::new(), String::new()));
                let ctx = VariableContext {
                    name: &name,
                    description: &description,
                    external_id: &external_id,
                    settings: Some(&settings),
                    password: password.as_deref(),
                    custom: Some(&vars),
                };
                let result = launch_with(&app_settings, &ctx, &extra);
                let Some(shared) = this.upgrade() else { return };
                let mut c = shared.lock().unwrap_or_else(|e| e.into_inner());
                c.set_status(match &result {
                    Ok(Some(code)) => format!("{app_name} avslutades ({code})"),
                    Ok(None) => format!("{app_name} kördes"),
                    Err(e) => format!("Kunde inte starta {app_name}: {e}"),
                });
                let after = settings.clone();
                c.launch_place = place;
                let started = c.start(title, settings, password.clone(), connection);
                c.launch_place = None;
                match started {
                    Ok(_) => c.after_connect(item.as_ref(), &after, password.as_deref()),
                    Err(e) => {
                        let _ = c.app.emit("status", format!("Anslutningen startades inte: {e}"));
                        c.set_status(format!("Anslutningen startades inte: {e}"));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Program efter att sessionen startats.
    pub fn after_connect(&mut self, item: Option<&Item>, settings: &ConnectionSettings, password: Option<&str>) {
        // Objektstatus efter en lyckad anslutning (`ItemStateSet`).
        if let Some(item) = item {
            self.item_state_connected(item.id);
        }
        if let (Some(item), Some(app)) = (item, settings.post_start_app) {
            let _ = self.run_app_for(app, item, settings, password);
        }
    }

    /// Skriver en historikpost i Rocket-databasen (tabellen Logs, anslutningshistorik) vid anslutning.
    pub fn log_connection(&mut self, id: Uuid, name: &str, settings: &ConnectionSettings) {
        let Backend::RocketSql { store, .. } = &self.backend else { return };
        let store = store.clone();
        let app = self.app.clone();
        let user = std::env::var("USERNAME").unwrap_or_default();
        let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
        let (name, details) = (name.to_string(), format!("Ansluten med Remotish ({}) till {}", settings.protocol.label(), settings.host));
        self.runtime.spawn(async move {
            if let Err(e) = store.lock().await.log_history(id, &name, &user, &computer, &details).await {
                let _ = app.emit("status", format!("Kunde inte skriva Rocket-historik: {e}"));
            }
        });
    }
}

/// Kör ett externt program från trädet (dubbelklick eller snabbmenyn).
#[tauri::command]
pub fn app_run(state: State<Shared>, id: Uuid) -> Result<String, String> {
    let mut c = state.lock();
    let id = c.snapshot.resolve_link(id).unwrap_or(id);
    c.require_app(id)?;
    c.run_app(id)
}
