//! Unit of Work сценариев аутентификации.
//!
//! Регистрация: пользователь и его сессия создаются в одной транзакции
//! SQLx: при ошибке откатывается вся операция, пользователь не остаётся
//! в БД. Смена пароля: новый хэш и отзыв всех сессий пользователя —
//! тоже одна транзакция. Событий после commit здесь нет — рассылку
//! и закрытие сокетов выполняет вызывающий код уже после успешного commit.

use crate::apps::auth::models::{AuthError, AuthOutcome, Identity};
use crate::apps::auth::repositories::{SessionRepository, UserRepository};
use crate::apps::auth::security;
use crate::infrastructure::db::{is_unique_violation, Db};

#[derive(Clone)]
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
    /// Хэш пароля вычислен вызывающим кодом до открытия транзакции;
    /// `expires_at` — момент окончания сессии (unix-секунды).
    pub async fn register(
        &self,
        username: &str,
        username_norm: &str,
        password_hash: &str,
        expires_at: i64,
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

        // Гонка: две транзакции могли пройти проверку до commit первой.
        // UNIQUE-индекс — последняя линия: проигравшая гонку получает
        // ошибку уникальности и превращает её в штатный UsernameTaken.
        let user = match self
            .users
            .insert(&mut *tx, username, username_norm, password_hash)
            .await
        {
            Ok(user) => user,
            Err(error) if is_unique_violation(&error) => {
                return Err(AuthError::UsernameTaken);
            }
            Err(error) => return Err(AuthError::Storage(error)),
        };

        let token = security::generate_token();
        let token_hash = security::token_hash(&token);
        self.sessions
            .insert(&mut *tx, user.id, &token_hash, expires_at)
            .await?;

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

    /// Сменить пароль и отозвать все сессии пользователя одной
    /// транзакцией: хэш вычислен вызывающим кодом до открытия
    /// транзакции. `Ok(false)` — пользователь исчез между проверкой
    /// и записью (транзакция откатана).
    pub async fn change_password(
        &self,
        user_id: u64,
        new_password_hash: &str,
    ) -> Result<bool, AuthError> {
        let mut tx = self
            .db
            .pool()
            .begin()
            .await
            .map_err(|e| AuthError::Storage(e.into()))?;

        let updated = self
            .users
            .update_password_hash(&mut *tx, user_id, new_password_hash)
            .await?;
        if updated == 0 {
            // Откат: сессии не тронуты, пароль не изменён.
            return Ok(false);
        }

        self.sessions.delete_by_user(&mut *tx, user_id).await?;

        tx.commit()
            .await
            .map_err(|e| AuthError::Storage(e.into()))?;
        Ok(true)
    }
}
