//! Команды приложения сообществ: намерение UI превращается в сообщение
//! протокола. Выбор сервера — единственный составной команды: он
//! обновляет состояние (выбранный сервер) и запрашивает участников,
//! а владельцу дополнительно — список приглашений.

use protocol::ClientMessage;

use crate::apps::auth::session::SessionDeps;
use crate::apps::chat::handlers::commands as chat_commands;
use crate::infrastructure::session::NetSession;

/// Запросить список своих серверов.
pub async fn list_guilds(session: &mut NetSession) {
    let _ = session.send_message(&ClientMessage::ListGuilds {}).await;
}

/// Создать сервер-сообщество (создатель становится владельцем).
pub async fn create_guild(session: &mut NetSession, name: String) {
    let _ = session
        .send_message(&ClientMessage::CreateGuild { name })
        .await;
}

/// Вступить в сервер по коду приглашения.
pub async fn join_guild(session: &mut NetSession, code: String) {
    let _ = session
        .send_message(&ClientMessage::JoinGuild { code })
        .await;
}

/// Выбрать сервер: показать его каналы, участников, владельцу —
/// приглашения.
///
/// Выбор обновляет состояние и запрашивает данные выбранного сервера
/// (комнаты и участники; приглашения — только владельцу). Голосовое
/// подключение не затрагивается: навигация не завершает звонок.
/// Ownership определяется по списку своих серверов и личности.
/// `None` — снять выбор.
pub async fn select_guild(session: &mut NetSession, deps: &SessionDeps, guild_id: Option<u64>) {
    // Владелец выбранного сервера: owner_id совпадает с личностью.
    let is_owner = deps.state.read(|st| {
        guild_id.is_some_and(|id| {
            st.guilds
                .iter()
                .any(|g| g.id == id && Some(g.owner_id) == st.identity.as_ref().map(|i| i.user_id))
        })
    });

    // Открытая комната прежнего сервера: чат этой комнаты закрывается
    // (подписка освобождается, данные очищаются).
    let previous_channel = deps.state.read(|st| st.selected_channel);

    deps.state.update(|st| {
        st.selected_guild = guild_id;
        st.guild_members.clear();
        st.guild_invites.clear();
        st.last_invite_code = None;
        // Комнаты и открытая комната привязаны к выбранному серверу.
        st.channels.clear();
        st.selected_channel = None;
        // Чат открытой комнаты привязан к тому же серверу.
        st.chat.reset_channel(None);
    });

    if let Some(channel_id) = previous_channel {
        chat_commands::unsubscribe_channel(session, channel_id).await;
    }

    let Some(guild_id) = guild_id else {
        return; // выбор снят: данные не запрашиваем
    };

    let _ = session
        .send_message(&ClientMessage::ListGuildMembers { guild_id })
        .await;
    crate::apps::channels::commands::list_channels(session, guild_id).await;
    if is_owner {
        let _ = session
            .send_message(&ClientMessage::ListInvites { guild_id })
            .await;
    }
}

/// Переименовать сервер (только владелец).
pub async fn rename_guild(session: &mut NetSession, guild_id: u64, name: String) {
    let _ = session
        .send_message(&ClientMessage::RenameGuild { guild_id, name })
        .await;
}

/// Покинуть сервер (участник, не владелец).
pub async fn leave_guild(session: &mut NetSession, guild_id: u64) {
    let _ = session
        .send_message(&ClientMessage::LeaveGuild { guild_id })
        .await;
}

/// Создать приглашение на сервер (только владелец).
pub async fn create_invite(session: &mut NetSession, guild_id: u64) {
    let _ = session
        .send_message(&ClientMessage::CreateInvite { guild_id })
        .await;
}

/// Отозвать приглашение (только владелец).
pub async fn revoke_invite(session: &mut NetSession, invite_id: u64) {
    let _ = session
        .send_message(&ClientMessage::RevokeInvite { invite_id })
        .await;
}
