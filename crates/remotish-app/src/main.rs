//! Remotish skrivbordsapp.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod buttons;
mod editor;
mod keymap;
mod remote_view;
mod pyhost;
mod script;
mod sftp_view;
mod smoke;
mod sql_dialog;
mod sync_view;
mod tftp_view;
mod zmodem_view;

fn main() {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Remotish")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    let result = eframe::run_native("Remotish", options, Box::new(|cc| Ok(Box::new(app::RemotishApp::new(cc)))));
    if let Err(e) = result {
        eprintln!("Remotish kunde inte starta: {e}");
        std::process::exit(2);
    }
    std::process::exit(smoke::EXIT_CODE.load(std::sync::atomic::Ordering::SeqCst));
}
