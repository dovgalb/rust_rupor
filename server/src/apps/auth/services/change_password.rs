//! Сценарий смены пароля: проверка текущего пароля, запись нового
//! хэша и отзыв всех сессий пользователя одной транзакцией (Unit of Work).
//! Дорогой расчёт Argon2 выполняется до открытия транзакции.
//!
//! Ошибки: неверный текущий пароль — `BadPassword` (та же ошибка, что
//! при входе: не раскрываем лишних деталей); исчезнувший пользователь —
//! `UserMissing` (транзакция откатана).

use std::sync::Arc;

use crate::apps::auth::models::AuthError;
use crate::apps::auth::repositories::{SessionRepository, UserRepository};
use crate::apps::auth::security;
use crate::apps::auth::uow::AuthUnitOfWork;
use crate::infrastructure::clock::Clock;
use crate::infrastructure::db::Db;

pub struct ChangePasswordService {
    db: Db,
    users: UserRepository,
    sessions: SessionRepository,
    uow: AuthUnitOfWork,
    clock: Arc<dyn Clock>,
}

impl ChangePasswordService {
    pub fn new(
        db: Db,
        users: UserRepository,
        sessions: SessionRepository,
        uow: AuthUnitOfWork,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            db,
            users,
            sessions,
            uow,
            clock,
        }
    }

    /// Сменить пароль владельца сессии `session_token`.
    /// После успешного смены все сессии пользователя отозваны:
    /// требуется повторный вход по новому паролю.
    pub async fn change(
        &self,
        session_token: &str,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        // Проверка нового пароля — до дорогих вычислений.
        protocol::validate_password(new_password).map_err(|_| AuthError::InvalidPassword)?;

        // Сессия должна быть действующей: просроченный токен пароля
        // не меняет (транспорт это проверяет и до маршрутизации).
        let token_hash = security::token_hash(session_token);
        let now = self.clock.now_secs();
        let Some(user_id) = self
            .sessions
            .user_id_by_token(self.db.pool(), &token_hash, now)
            .await
            .map_err(AuthError::Storage)?
        else {
            return Err(AuthError::Unauthenticated);
        };
        let Some(user) = self
            .users
            .find_by_id(self.db.pool(), user_id)
            .await
            .map_err(AuthError::Storage)?
        else {
            return Err(AuthError::UserMissing);
        };

        // Argon2 — вне рабочих потоков Tokio (см. security).
        if !security::verify_password_async(current_password, &user.password_hash).await {
            return Err(AuthError::BadPassword);
        }
        let new_hash = security::hash_password_async(new_password)
            .await
            .map_err(AuthError::Hash)?;

        // Хэш и отзыв сессий — одна транзакция; после commit сокеты
        // закрывает вызывающий код.
        match self.uow.change_password(user_id, &new_hash).await? {
            true => Ok(()),
            false => Err(AuthError::UserMissing),
        }
    }
}
