//! Сервис сессий: идентичность по токену, проверка действия сессии
//! и отзыв (logout). Срок действия учитывается через [`Clock`]:
//! тесты подменяют часы и проверяют истечение без ожидания.

use std::sync::Arc;

use crate::apps::auth::models::{AuthError, Identity};
use crate::apps::auth::repositories::{SessionRepository, UserRepository};
use crate::apps::auth::security;
use crate::infrastructure::clock::Clock;
use crate::infrastructure::db::Db;

pub struct SessionService {
    db: Db,
    users: UserRepository,
    sessions: SessionRepository,
    clock: Arc<dyn Clock>,
}

impl SessionService {
    pub fn new(
        db: Db,
        users: UserRepository,
        sessions: SessionRepository,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            db,
            users,
            sessions,
            clock,
        }
    }

    /// Идентичность по токену сессии. `None` — токен невалиден,
    /// удалён или истёк.
    pub async fn identity_by_token(&self, token: &str) -> Result<Option<Identity>, AuthError> {
        let token_hash = security::token_hash(token);
        let now = self.clock.now_secs();
        let user_id = self
            .sessions
            .user_id_by_token(self.db.pool(), &token_hash, now)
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

    /// Действительна ли сессия (не истекла и не отозвана). Транспорт
    /// вызывает это для активного сокета перед командами и периодически.
    pub async fn is_active(&self, token: &str) -> Result<bool, AuthError> {
        let token_hash = security::token_hash(token);
        let now = self.clock.now_secs();
        let user_id = self
            .sessions
            .user_id_by_token(self.db.pool(), &token_hash, now)
            .await
            .map_err(AuthError::Storage)?;
        Ok(user_id.is_some())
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
