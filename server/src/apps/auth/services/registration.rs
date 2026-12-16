//! Сценарий регистрации: проверка ввода, хэш пароля и создание
//! пользователя с сессией одной транзакцией (Unit of Work).

use crate::apps::auth::models::{AuthError, AuthOutcome};
use crate::apps::auth::security;
use crate::apps::auth::uow::AuthUnitOfWork;

pub struct RegistrationService {
    uow: AuthUnitOfWork,
}

impl RegistrationService {
    pub fn new(uow: AuthUnitOfWork) -> Self {
        Self { uow }
    }

    /// Зарегистрировать нового пользователя.
    /// Дорогой расчёт хэша (Argon2) выполняется до открытия транзакции:
    /// транзакция не удерживается во время вычислений.
    pub async fn register(&self, username: &str, password: &str) -> Result<AuthOutcome, AuthError> {
        protocol::validate_username(username).map_err(|_| AuthError::InvalidUsername)?;
        protocol::validate_password(password).map_err(|_| AuthError::InvalidPassword)?;

        let password_hash = security::hash_password(password).map_err(AuthError::Hash)?;
        let username_norm = protocol::normalize_username(username);

        self.uow
            .register(username.trim(), &username_norm, &password_hash)
            .await
    }
}
