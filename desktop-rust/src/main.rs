#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio_win32;
mod capture;
mod codec_mf;
mod config;
mod crypto;
mod file_transfer;
mod i18n;
mod icon;
mod input_win32;
mod nostr;
mod protocol;
mod updater;
mod viewport;
mod webrtc_session;

use eframe::egui;

fn main() -> eframe::Result<()> {
    // Ensure rustls uses ring (pure Rust / zero CMake aws-lc)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    input_win32::init_dpi_awareness();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let rt_handle = rt.handle().clone();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DirectDesk — P2P Remote Desktop")
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([860.0, 580.0])
            .with_icon(std::sync::Arc::new(icon::build_window_icon())),
        ..Default::default()
    };

    eframe::run_native(
        "DirectDesk",
        options,
        Box::new(move |cc| Ok(Box::new(app::DirectDeskApp::new(cc, rt_handle)))),
    )
}
