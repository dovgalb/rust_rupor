//! Сценарии приложения аутентификации.

mod login;
mod registration;
mod session;

pub use login::LoginService;
pub use registration::RegistrationService;
pub use session::SessionService;
