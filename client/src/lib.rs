//! Клиент голосовых комнат `rast_rupor`: eframe + egui UI,
//! WebSocket-протокол, Opus-аудио через cpal.
//!
//! Точки входа: [`run`] (библиотека) и бинарь `rast_rupor_client`.

pub mod app;
pub mod audio;
pub mod net;
pub mod state;
pub mod theme;

use std::sync::{Arc, Mutex};

use eframe::egui;

/// Размер окна по умолчанию.
const WINDOW_SIZE: [f32; 2] = [720.0, 640.0];
/// Минимальный размер окна.
const MIN_WINDOW_SIZE: [f32; 2] = [480.0, 560.0];

/// Запустить клиент. Блокирует вызывающий поток до закрытия окна.
pub fn run() -> eframe::Result {
    // Свой контекст egui: сетевой поток использует его для request_repaint.
    let ctx = egui::Context::default();
    theme::apply(&ctx);

    let state = Arc::new(Mutex::new(state::NetState::default()));
    let net = net::spawn_net(Arc::clone(&state), ctx.clone());
    let app = app::RuporApp::new(net, Arc::clone(&state));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(WINDOW_SIZE)
            .with_min_inner_size(MIN_WINDOW_SIZE),
        centered: true,
        ..Default::default()
    };

    eframe::run_native_ext(
        "Rast Rupor",
        options,
        Some(ctx),
        Box::new(move |_cc| Ok(Box::new(app))),
    )
}
