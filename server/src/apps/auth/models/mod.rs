//! Модели приложения аутентификации: идентичность, результат
//! успешного сценария и ошибки предметной области.

mod error;

pub use error::AuthError;

/// Идентичность пользователя в сессии.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub user_id: u64,
    pub username: String,
}

/// Результат успешного сценария register/login/auth: идентичность
/// и токен сессии. `None` у токена — для auth: auth не создаёт
/// новую сессию, клиент продолжает пользоваться предъявленным токеном.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthOutcome {
    pub identity: Identity,
    pub token: Option<String>,
}
