//! Unit of Work сценария регистрации.
//!
//! Пользователь и его сессия создаются в одной транзакции SQLx:
//! при ошибке откатывается вся операция, пользователь не остаётся в БД.
//! Событий после commit здесь нет — рассылку выполняет вызывающий код
//! уже после успешного commit.

use crate::apps::auth::models::{AuthError, AuthOutcome, Identity};
use crate::apps::auth::repositories::{SessionRepository, UserRepository};
use crate::apps::auth::security;
use crate::infrastructure::db::Db;

pub struct AuthUnitOfWork {
    db: Db,
    users: UserRepository,
    sessions: SessionRepository,
}

impl AuthUnitOfWork {
    pub fn new(db: Db, users: UserRepository, sessions: SessionRepository) -> Self {
        Self {
            db,
            users,
            sessions,
        }
    }

    /// Создать пользователя и сессию одной транзакцией.
    /// Хэш пароля вычислен вызывающим кодом до открытия транзакции.
    pub async fn register(
        &self,
        username: &str,
        username_norm: &str,
        password_hash: &str,
    ) -> Result<AuthOutcome, AuthError> {
        let mut tx = self
            .db
            .pool()
            .begin()
            .await
            .map_err(|e| AuthError::Storage(e.into()))?;

        // Проверка уникальности внутри транзакции: SQLite сериализует
        // писателей, поэтому две гонящиеся регистрации не пройдут
        // проверку одновременно.
        if self
            .users
            .find_by_norm(&mut *tx, username_norm)
            .await?
            .is_some()
        {
            return Err(AuthError::UsernameTaken);
        }

        let user = self
            .users
            .insert(&mut *tx, username, username_norm, password_hash)
            .await?;
        let token = security::generate_token();
        let token_hash = security::token_hash(&token);
        self.sessions.insert(&mut *tx, user.id, &token_hash).await?;

        tx.commit()
            .await
            .map_err(|e| AuthError::Storage(e.into()))?;

        Ok(AuthOutcome {
            identity: Identity {
                user_id: user.id,
                username: user.username,
            },
            token: Some(token),
        })
    }
}
