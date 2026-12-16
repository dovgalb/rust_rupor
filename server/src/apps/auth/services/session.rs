//! Сервис сессий: идентичность по токену и отзыв сессии (logout).

use crate::apps::auth::models::{AuthError, Identity};
use crate::apps::auth::repositories::{SessionRepository, UserRepository};
use crate::apps::auth::security;
use crate::infrastructure::db::Db;

pub struct SessionService {
    db: Db,
    users: UserRepository,
    sessions: SessionRepository,
}

impl SessionService {
    pub fn new(db: Db, users: UserRepository, sessions: SessionRepository) -> Self {
        Self {
            db,
            users,
            sessions,
        }
    }

    /// Идентичность по токену сессии. `None` — токен невалиден или удалён.
    pub async fn identity_by_token(&self, token: &str) -> Result<Option<Identity>, AuthError> {
        let token_hash = security::token_hash(token);
        let user_id = self
            .sessions
            .user_id_by_token(self.db.pool(), &token_hash)
            .await
            .map_err(AuthError::Storage)?;
        let Some(user_id) = user_id else {
            return Ok(None);
        };
        let user = self
            .users
            .find_by_id(self.db.pool(), user_id)
            .await
            .map_err(AuthError::Storage)?;
        Ok(user.map(|user| Identity {
            user_id: user.id,
            username: user.username,
        }))
    }

    /// Отозвать сессию (logout). Отсутствующий токен — не ошибка.
    pub async fn revoke(&self, token: &str) -> Result<(), AuthError> {
        let token_hash = security::token_hash(token);
        self.sessions
            .delete(self.db.pool(), &token_hash)
            .await
            .map_err(AuthError::Storage)
    }
}
