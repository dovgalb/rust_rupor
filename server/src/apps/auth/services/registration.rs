//! Сценарий регистрации: проверка ввода, хэш пароля и создание
//! пользователя с сессией одной транзакцией (Unit of Work).

use std::sync::Arc;
use std::time::Duration;

use crate::apps::auth::models::{AuthError, AuthOutcome};
use crate::apps::auth::security;
use crate::apps::auth::uow::AuthUnitOfWork;
use crate::infrastructure::clock::{expires_at, Clock};

pub struct RegistrationService {
    uow: AuthUnitOfWork,
    clock: Arc<dyn Clock>,
    session_ttl: Duration,
}

impl RegistrationService {
    pub fn new(uow: AuthUnitOfWork, clock: Arc<dyn Clock>, session_ttl: Duration) -> Self {
        Self {
            uow,
            clock,
            session_ttl,
        }
    }

    /// Зарегистрировать нового пользователя.
    /// Дорогой расчёт хэша (Argon2) выполняется до открытия транзакции:
    /// транзакция не удерживается во время вычислений.
    pub async fn register(&self, username: &str, password: &str) -> Result<AuthOutcome, AuthError> {
        protocol::validate_username(username).map_err(|_| AuthError::InvalidUsername)?;
        protocol::validate_password(password).map_err(|_| AuthError::InvalidPassword)?;

        let password_hash = security::hash_password_async(password)
            .await
            .map_err(AuthError::Hash)?;
        let username_norm = protocol::normalize_username(username);
        let expires_at = expires_at(self.clock.now_secs(), self.session_ttl);

        self.uow
            .register(username.trim(), &username_norm, &password_hash, expires_at)
            .await
    }
}
