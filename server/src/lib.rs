//! Сервер голосовых комнат `rast_rupor`.
//!
//! Архитектура: axum + WebSocket (`ws`), SQLite (sqlx) для пользователей,
//! сессий и метаданных комнат, in-memory реестр онлайн-состояния (`rooms`).

pub mod auth;
pub mod config;
pub mod constants;
pub mod db;
pub mod rooms;
pub mod ws;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::routing::get;

/// Разделяемое состояние сервера.
pub struct AppState {
    pub db: db::Db,
    pub hub: rooms::Hub,
}

/// Собрать роутер. Единственный endpoint — WebSocket `/ws`.
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/ws", get(ws::ws_handler))
        .with_state(state)
}

/// Запустить сервер на указанном адресе.
pub async fn serve(state: Arc<AppState>, bind_addr: SocketAddr) {
    let listener = tokio::net::TcpListener::bind(bind_addr).await.unwrap_or_else(|e| {
        // Нарушение — ошибка конфигурации/окружения, а не рантайм-состояние.
        panic!("failed to bind {bind_addr}: {e}");
    });
    tracing::info!(%bind_addr, "server listening");
    axum::serve(listener, router(state))
        .await
        .expect("server loop failed");
}