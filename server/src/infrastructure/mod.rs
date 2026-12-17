//! Инфраструктура: общие адаптеры транспорта, БД, реестра соединений,
//! часов и ограничения частоты попыток.
//! Приложения вызывают соседние модули только через их публичный API.

pub mod clock;
pub mod connections;
pub mod db;
pub(crate) mod legacy_rooms;
pub mod rate_limit;
pub mod ws;
