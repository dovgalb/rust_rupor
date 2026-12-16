//! Прикладной слой: код сгруппирован по функциям предметной области.
//! В каждом приложении только те слои, у которых есть обязанности:
//! `models` (типы и ошибки), `repositories` (БД), `services` (сценарии),
//! `handlers` (команды и события), `uow` (транзакции).

pub mod audio;
pub mod auth;
pub mod channels;
pub mod chat;
pub mod guilds;
