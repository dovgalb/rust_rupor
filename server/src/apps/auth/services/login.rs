//! Сценарий входа: поиск пользователя, проверка пароля, новая сессия
//! со сроком действия. Транзакция не нужна: запись одна (создание сессии).

use std::sync::Arc;
use std::time::Duration;

use crate::apps::auth::models::{AuthError, AuthOutcome, Identity};
use crate::apps::auth::repositories::{SessionRepository, UserRepository};
use crate::apps::auth::security;
use crate::infrastructure::clock::{expires_at, Clock};
use crate::infrastructure::db::Db;

pub struct LoginService {
    db: Db,
    users: UserRepository,
    sessions: SessionRepository,
    clock: Arc<dyn Clock>,
    session_ttl: Duration,
}

impl LoginService {
    pub fn new(
        db: Db,
        users: UserRepository,
        sessions: SessionRepository,
        clock: Arc<dyn Clock>,
        session_ttl: Duration,
    ) -> Self {
        Self {
            db,
            users,
            sessions,
            clock,
            session_ttl,
        }
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<AuthOutcome, AuthError> {
        // Короткий/слишком длинный пароль не может принадлежать аккаунту
        // (при регистрации он отклоняется), поэтому не идём в БД: та же
        // ошибка, что и при неверном пароле.
        if protocol::validate_password(password).is_err() {
            return Err(AuthError::BadPassword);
        }
        let username_norm = protocol::normalize_username(username);
        let user = self
            .users
            .find_by_norm(self.db.pool(), &username_norm)
            .await
            .map_err(AuthError::Storage)?;
        // Несуществующий пользователь и неверный пароль — одна ошибка,
        // чтобы не раскрывать наличие учётной записи.
        let Some(user) = user else {
            return Err(AuthError::BadPassword);
        };
        // Argon2 — вне рабочих потоков Tokio (см. security).
        if !security::verify_password_async(password, &user.password_hash).await {
            return Err(AuthError::BadPassword);
        }
        let token = security::generate_token();
        let token_hash = security::token_hash(&token);
        let expires_at = expires_at(self.clock.now_secs(), self.session_ttl);
        self.sessions
            .insert(self.db.pool(), user.id, &token_hash, expires_at)
            .await
            .map_err(AuthError::Storage)?;
        Ok(AuthOutcome {
            identity: Identity {
                user_id: user.id,
                username: user.username,
            },
            token: Some(token),
        })
    }
}
