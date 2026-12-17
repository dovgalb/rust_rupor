//! Приложение голоса: голосовое присутствие (каналы сообществ,
//! участники, mute) и ретрансляция бинарных кадров. Персистентных
//! данных нет: онлайн-состояние живёт только в памяти.

pub mod handlers;
pub mod models;
pub mod presence;

pub use handlers::AudioHandler;
pub use models::PresenceError;
pub use presence::VoicePresence;
