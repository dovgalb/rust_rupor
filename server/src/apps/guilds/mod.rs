//! Приложение серверов-сообщества: членства, участники, приглашения.
//!
//! Сообщество (`guild`) существует независимо от подключения и
//! присутствия в голосе: членство хранится в БД, рассылки событий
//! уходят только действующим участникам через реестр соединений.
//! Старые комнаты (`apps/channels`) до этапа 08 живут отдельно.

pub mod code;
pub mod handlers;
pub mod models;
pub mod repositories;
pub mod services;
pub mod uow;

pub use handlers::GuildHandler;
pub use models::{GuildError, GuildMemberRecord, GuildRecord, InviteRecord, JoinOutcome};
pub use repositories::{GuildRepository, InviteRepository, MembershipRepository};
pub use services::GuildService;
pub use uow::GuildUnitOfWork;
