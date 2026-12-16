//! Клиент голосовых комнат `rast_rupor`: eframe + egui UI,
//! WebSocket-протокол, Opus-аудио через cpal.
//!
//! Точки входа: [`run`] (библиотека) и бинарь `rast_rupor_client`.

pub mod app;
pub mod audio;
pub mod net;
pub mod state;

use std::sync::{Arc, Mutex};

use eframe::egui;

/// Запустить клиент. Блокирует вызывающий поток до закрытия окна.
pub fn run() -> eframe::Result {
    // Свой контекст egui: сетевой поток использует его для request_repaint.
    let ctx = egui::Context::default();
    let state = Arc::new(Mutex::new(state::NetState::default()));
    let net = net::spawn_net(Arc::clone(&state), ctx.clone());
    let app = app::RuporApp::new(net, Arc::clone(&state));

    eframe::run_native_ext(
        "Rast Rupor",
        eframe::NativeOptions::default(),
        Some(ctx),
        Box::new(move |_cc| Ok(Box::new(app))),
    )
}
