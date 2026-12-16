//! Команды приложения каналов: создание, вход и выход из комнаты.
//!
//! Команды уходят серверу как есть; оптимистичная очистка состояния
//! после выхода нужна потому, что сервер на `leave_room` не отвечает.

use protocol::ClientMessage;

use crate::apps::auth::session::SessionDeps;
use crate::infrastructure::session::NetSession;

/// Создать комнату (текущую комнату сервер покидает атомарно).
pub async fn create_room(session: &mut NetSession, name: String) {
    let _ = session
        .send_message(&ClientMessage::CreateRoom { name })
        .await;
}

/// Войти в комнату по коду (текущую комнату сервер покидает атомарно).
pub async fn join_room(session: &mut NetSession, code: String) {
    let _ = session
        .send_message(&ClientMessage::JoinRoom { code })
        .await;
}

/// Покинуть текущую комнату. Сервер на leave не отвечает: чистим
/// состояние оптимистично, звук останавливаем.
pub async fn leave_room(session: &mut NetSession, deps: &SessionDeps) {
    let _ = session.send_message(&ClientMessage::LeaveRoom {}).await;
    deps.audio.stop();
    deps.state.update(|st| {
        st.room = None;
        st.muted = false;
        st.speaking.clear();
    });
}
