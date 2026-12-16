//! Сценарий входа: поиск пользователя, проверка пароля, новая сессия.
//! Транзакция не нужна: запись одна (создание сессии).

use crate::apps::auth::models::{AuthError, AuthOutcome, Identity};
use crate::apps::auth::repositories::{SessionRepository, UserRepository};
use crate::apps::auth::security;
use crate::infrastructure::db::Db;

pub struct LoginService {
    db: Db,
    users: UserRepository,
    sessions: SessionRepository,
}

impl LoginService {
    pub fn new(db: Db, users: UserRepository, sessions: SessionRepository) -> Self {
        Self {
            db,
            users,
            sessions,
        }
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<AuthOutcome, AuthError> {
        // Короткий пароль не может принадлежать аккаунту (при регистрации
        // он отклоняется), поэтому не идём в БД: та же ошибка, что и
        // при неверном пароле.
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
        if !security::verify_password(password, &user.password_hash) {
            return Err(AuthError::BadPassword);
        }
        let token = security::generate_token();
        let token_hash = security::token_hash(&token);
        self.sessions
            .insert(self.db.pool(), user.id, &token_hash)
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
