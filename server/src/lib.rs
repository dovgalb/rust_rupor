//! Сервер голосовых комнат `rast_rupor`.
//!
//! Архитектура: axum + WebSocket (`/ws`), SQLite (sqlx) для пользователей,
//! сессий и метаданных комнат, in-memory голосовое присутствие.
//! Код сгруппирован по функциям в `apps/` (auth, channels, audio),
//! общие адаптеры — в `infrastructure/` (транспорт, БД, реестр соединений),
//! сборка всех слоёв — в `di/` ([ServerContainer]).

pub mod apps;
pub mod config;
pub mod constants;
pub mod di;
pub mod infrastructure;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::routing::get;
use axum::serve::ListenerExt;
use axum::Router;

pub use di::ServerContainer;

use crate::infrastructure::ws;

/// Собрать роутер. Единственный endpoint — WebSocket `/ws`.
pub fn router(container: Arc<ServerContainer>) -> Router {
    Router::new()
        .route("/ws", get(ws::ws_handler))
        .with_state(container)
}

/// Запустить сервер на указанном адресе.
/// Адрес соединение прокидывается в обработчик через `ConnectInfo`
/// (нужен антибрутфорсу по IP).
pub async fn serve(container: Arc<ServerContainer>, bind_addr: SocketAddr) {
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .unwrap_or_else(|e| {
            // Нарушение — ошибка конфигурации/окружения, а не рантайм-состояние.
            panic!("failed to bind {bind_addr}: {e}");
        });
    // Короткие кадры голоса должны уходить каждые 20 мс даже при
    // значительном времени ожидания подтверждения предыдущего сегмента.
    let listener = listener.tap_io(|tcp| {
        if let Err(error) = tcp.set_nodelay(true) {
            tracing::warn!(%error, "failed to enable TCP_NODELAY");
        }
    });
    tracing::info!(%bind_addr, "server listening");
    axum::serve(
        listener,
        router(container).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("server loop failed");
}
