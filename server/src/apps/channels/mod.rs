//! Приложение старых комнат: персистентные данные комнаты (`rooms`),
//! вход в голосовое присутствие и выход из него.
//! Модель будет переведена на комнаты сообществ на этапе 08.

pub mod code;
pub mod handlers;
pub mod models;
pub mod repositories;
pub mod services;

pub use handlers::RoomsHandler;
pub use models::{RoomRecord, RoomsError};
pub use repositories::RoomRepository;
pub use services::RoomsService;
