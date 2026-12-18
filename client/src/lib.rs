//! Клиент голосовых комнат `rast_rupor`: eframe + egui UI,
//! WebSocket-протокол, Opus-аудио через cpal.
//!
//! Архитектура: код сгруппирован по функциям в `apps/` (auth, channels,
//! audio), общие адаптеры — в `infrastructure/` (транспорт, состояние,
//! часы, сетевой поток), общий UI-слой — в `ui/` (тема, элементы,
//! оболочка), сборка всех слоёв — в `di/` ([`ClientContainer`]).
//!
//! Точки входа: [`run`] (библиотека) и бинарь `rast_rupor_client`.

pub mod apps;
pub mod di;
pub mod infrastructure;
pub mod ui;

use std::sync::Arc;

use eframe::egui;

use crate::di::ClientContainer;
use crate::infrastructure::state::RepaintHook;
use crate::ui::RuporApp;

/// Размер окна по умолчанию (широкое: раскладка в духе Discord —
/// полоса серверов, панель каналов, переписка, участники).
const WINDOW_SIZE: [f32; 2] = [1100.0, 700.0];
/// Минимальный размер окна.
const MIN_WINDOW_SIZE: [f32; 2] = [480.0, 560.0];

/// Запустить клиент. Блокирует вызывающий поток до закрытия окна.
pub fn run() -> eframe::Result {
    // Свой контекст egui: сетевой поток использует его для request_repaint.
    let ctx = egui::Context::default();
    ui::theme::apply(&ctx);

    // Хук перерисовки: сетевой поток просит окно перерисоваться
    // после изменения состояния.
    let repaint: RepaintHook = {
        let ctx = ctx.clone();
        Arc::new(move || ctx.request_repaint())
    };

    let container = ClientContainer::spawn(repaint);
    let app = RuporApp::new(container);

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size(WINDOW_SIZE)
        .with_min_inner_size(MIN_WINDOW_SIZE);
    if let Some(icon) = ui::logo::icon_data() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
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
