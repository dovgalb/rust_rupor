//! Репозитории сообществ: запросы к таблицам `guilds`,
//! `guild_memberships` и `guild_invites`. Методы принимают executor —
//! пул вне транзакций или открытую транзакцию внутри Unit of Work.

mod guilds;

pub use guilds::{GuildRepository, InviteRepository, MembershipRepository};
