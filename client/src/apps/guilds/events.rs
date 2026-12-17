//! События приложения сообществ: сервер → состояние. Все обработчики
//! чистые (кроме записи в состояние): список своих серверов, выбранный
//! сервер, его участники и приглашения, код приглашения один раз.
//!
//! События рассылки (`guild_renamed`, `guild_member_joined`,
//! `guild_member_left`) приходят сервером в любой момент: обновляют
//! состояние, UI перерисовывается хуком — повторный вход не нужен.

use protocol::{GuildInfo, GuildMember, InviteInfo};

use crate::apps::auth::session::SessionDeps;

/// Список своих серверов: заменить состояние (полное обновление).
/// Если выбранный сервер исчез из списка — снять выбор.
pub fn on_guild_list(deps: &SessionDeps, guilds: Vec<GuildInfo>) {
    deps.state.update(|st| {
        st.guilds = guilds;
        st.error = None;
        let selected_gone = st
            .selected_guild
            .is_some_and(|id| !st.guilds.iter().any(|g| g.id == id));
        if selected_gone {
            clear_selection(st);
        }
    });
}

/// Сервер создан владельцем: добавить в список (по id, порядок
/// детерминированный).
pub fn on_guild_created(deps: &SessionDeps, guild: GuildInfo) {
    insert_guild(deps, guild);
}

/// Вступление по приглашению выполнено (в том числе повторное):
/// сервер в списке, дубликат не создаётся.
pub fn on_guild_joined(deps: &SessionDeps, guild: GuildInfo) {
    insert_guild(deps, guild);
}

fn insert_guild(deps: &SessionDeps, guild: GuildInfo) {
    deps.state.update(|st| {
        st.guilds.retain(|g| g.id != guild.id);
        st.guilds.push(guild);
        st.guilds.sort_by_key(|g| g.id);
        st.error = None;
    });
}

/// Сервер покинут: убрать из списка; если он был выбран — снять выбор
/// и очистить панель.
pub fn on_guild_left(deps: &SessionDeps, guild_id: u64) {
    deps.state.update(|st| {
        st.guilds.retain(|g| g.id != guild_id);
        if st.selected_guild == Some(guild_id) {
            clear_selection(st);
        }
        st.error = None;
    });
}

/// Сервер переименован: обновить имя в списке (свои сервера и выбранный).
pub fn on_guild_renamed(deps: &SessionDeps, guild_id: u64, name: String) {
    deps.state.update(|st| {
        if let Some(guild) = st.guilds.iter_mut().find(|g| g.id == guild_id) {
            guild.name = name;
        }
    });
}

/// В сообщество вступил участник: если сообщество выбрано — добавить
/// в состав (дубликат не создаётся).
pub fn on_guild_member_joined(deps: &SessionDeps, guild_id: u64, member: GuildMember) {
    deps.state.update(|st| {
        if st.selected_guild == Some(guild_id)
            && !st.guild_members.iter().any(|m| m.user_id == member.user_id)
        {
            st.guild_members.push(member);
            st.guild_members.sort_by_key(|m| m.user_id);
        }
    });
}

/// Участник покинул сообщество: если оно выбрано — убрать из состава.
pub fn on_guild_member_left(deps: &SessionDeps, guild_id: u64, user_id: u64) {
    deps.state.update(|st| {
        if st.selected_guild == Some(guild_id) {
            st.guild_members.retain(|m| m.user_id != user_id);
        }
    });
}

/// Список участников выбранного сервера: заменить состав.
pub fn on_guild_members(deps: &SessionDeps, guild_id: u64, members: Vec<GuildMember>) {
    deps.state.update(|st| {
        if st.selected_guild == Some(guild_id) {
            st.guild_members = members;
            st.error = None;
        }
    });
}

/// Приглашение создано: код показывается один раз; в список
/// приглашений выбранного сервера — запись без кода.
pub fn on_invite_created(
    deps: &SessionDeps,
    guild_id: u64,
    invite_id: u64,
    code: String,
    expires_at: i64,
) {
    deps.state.update(|st| {
        st.last_invite_code = Some(code);
        st.error = None;
        if st.selected_guild == Some(guild_id) {
            st.guild_invites.retain(|i| i.id != invite_id);
            st.guild_invites.push(InviteInfo {
                id: invite_id,
                guild_id,
                expires_at,
            });
            st.guild_invites.sort_by_key(|i| i.id);
        }
    });
}

/// Список действующих приглашений выбранного сервера: заменить.
pub fn on_invite_list(deps: &SessionDeps, guild_id: u64, invites: Vec<InviteInfo>) {
    deps.state.update(|st| {
        if st.selected_guild == Some(guild_id) {
            st.guild_invites = invites;
            st.error = None;
        }
    });
}

/// Приглашение отозвано: убрать из списка выбранного сервера.
pub fn on_invite_revoked(deps: &SessionDeps, invite_id: u64) {
    deps.state.update(|st| {
        st.guild_invites.retain(|i| i.id != invite_id);
    });
}

/// Снять выбор сервера и очистить его панель.
fn clear_selection(st: &mut crate::infrastructure::state::AppState) {
    st.selected_guild = None;
    st.guild_members.clear();
    st.guild_invites.clear();
    st.last_invite_code = None;
    // Комнаты и открытая комната привязаны к выбранному серверу.
    st.channels.clear();
    st.selected_channel = None;
    // Чат открытой комнаты привязан к тому же серверу: сервер чистит
    // подписки при выходе из сообщества и удалении комнаты, поэтому
    // отписка клиенту не нужна — данные очищаются локально.
    st.chat.clear_channel();
}
