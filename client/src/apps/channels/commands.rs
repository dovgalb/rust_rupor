//! Команды приложения каналов: команды серверов-сообществ (`channels`)
//! и старые комнаты по коду (вход в голос сохраняется до этапа 08).
//!
//! Команды уходят серверу как есть; оптимистичная очистка состояния
//! после выхода из старой комнаты нужна потому, что сервер на
//! `leave_room` не отвечает. Выбор текстовой комнаты — операция
//! только состояния: список комнат уже загружен, подписка на чат
//! появится на этапе 06.

use protocol::{ChannelType, ClientMessage};

use crate::apps::auth::session::SessionDeps;
use crate::infrastructure::session::NetSession;

/// Запросить список комнат сервера (при выборе сервера).
pub async fn list_channels(session: &mut NetSession, guild_id: u64) {
    let _ = session
        .send_message(&ClientMessage::ListChannels { guild_id })
        .await;
}

/// Создать комнату сервера (только владелец).
pub async fn create_channel(
    session: &mut NetSession,
    guild_id: u64,
    name: String,
    channel_type: ChannelType,
) {
    let _ = session
        .send_message(&ClientMessage::CreateChannel {
            guild_id,
            name,
            channel_type,
        })
        .await;
}

/// Переименовать комнату (только владелец).
pub async fn rename_channel(session: &mut NetSession, channel_id: u64, name: String) {
    let _ = session
        .send_message(&ClientMessage::RenameChannel { channel_id, name })
        .await;
}

/// Удалить комнату (только владелец; UI подтверждает удаление).
pub async fn delete_channel(session: &mut NetSession, channel_id: u64) {
    let _ = session
        .send_message(&ClientMessage::DeleteChannel { channel_id })
        .await;
}

/// Открыть текстовую комнату выбранного сервера: только состояние.
/// `None` — пустое состояние центра (выбор снимается всегда).
/// Голосовые комнаты не открываются до этапа 08, выбор игнорируется.
pub fn select_channel(deps: &SessionDeps, channel_id: Option<u64>) {
    // Снятие выбора (None) выполняется без проверки.
    let Some(id) = channel_id else {
        deps.state.update(|st| st.selected_channel = None);
        return;
    };
    // Комната должна быть текстовой и принадлежать выбранному серверу.
    let valid = deps.state.read(|st| {
        st.channels.iter().any(|c| {
            c.id == id
                && Some(c.guild_id) == st.selected_guild
                && c.channel_type == ChannelType::Text
        })
    });
    if valid {
        deps.state.update(|st| st.selected_channel = channel_id);
    }
}

/// Создать старую комнату (текущую комнату сервер покидает атомарно).
pub async fn create_room(session: &mut NetSession, name: String) {
    let _ = session
        .send_message(&ClientMessage::CreateRoom { name })
        .await;
}

/// Войти в старую комнату по коду (текущую комнату сервер покидает атомарно).
pub async fn join_room(session: &mut NetSession, code: String) {
    let _ = session
        .send_message(&ClientMessage::JoinRoom { code })
        .await;
}

/// Покинуть старую комнату. Сервер на leave не отвечает: чистим
/// состояние оптимистично, звук останавливаем. Голосовое подключение
/// независимо от выбранного сервера и текстовой комнаты.
pub async fn leave_room(session: &mut NetSession, deps: &SessionDeps) {
    let _ = session.send_message(&ClientMessage::LeaveRoom {}).await;
    deps.audio.stop();
    deps.state.update(|st| {
        st.room = None;
        st.muted = false;
        st.speaking.clear();
    });
}
