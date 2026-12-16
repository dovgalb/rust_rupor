//! Модели приложения серверов-сообществ: записи хранения, результаты
//! сценариев и ошибки предметной области.

use crate::infrastructure::db::DbError;

#[derive(Debug, thiserror::Error)]
pub enum GuildError {
    #[error("guild name does not pass validation")]
    InvalidGuildName,
    /// Сообщество не найдено или пользователь в него не входит:
    /// единая ошибка, наличие чужого сообщества не раскрывается.
    #[error("guild not found or user is not a member")]
    GuildNotFound,
    #[error("action requires the guild owner")]
    NotGuildOwner,
    #[error("owner cannot leave their own guild")]
    OwnerCannotLeave,
    #[error("invitation code not found or revoked")]
    InviteNotFound,
    #[error("invitation has expired")]
    InviteExpired,
    #[error("storage failure: {0}")]
    Storage(#[from] DbError),
}

/// Запись сервера-сообщества (таблица `guilds`).
/// `owner_id` — однозначный источник информации о владельце.
#[derive(Debug, Clone, PartialEq)]
pub struct GuildRecord {
    pub id: u64,
    pub name: String,
    pub owner_id: u64,
}

/// Участник сообщества (модель списка участников).
#[derive(Debug, Clone, PartialEq)]
pub struct GuildMemberRecord {
    pub user_id: u64,
    pub username: String,
    pub is_owner: bool,
}

/// Действующее приглашение (таблица `guild_invites`): код не хранится,
/// в БД только хэш.
#[derive(Debug, Clone, PartialEq)]
pub struct InviteRecord {
    pub id: u64,
    pub guild_id: u64,
    /// unix-секунды: приглашение действует, пока `expires_at > now`.
    pub expires_at: i64,
}

/// Результат вступления по приглашению: сообщество и флаг «членство
/// создано этим вступлением» (повторное вступление идемпотентно и
/// не порождает рассылку `guild_member_joined`).
#[derive(Debug, Clone, PartialEq)]
pub struct JoinOutcome {
    pub guild: GuildRecord,
    pub was_new: bool,
}
