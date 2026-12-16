//! Хендлер приложения аутентификации: первое сообщение соединения
//! (register/login/auth), logout, смена пароля, проверка действия
//! сессии и сопоставление ошибок предметной области с кодами ошибок
//! протокола.

use protocol::{ClientMessage, ErrorCode};

use crate::apps::auth::models::{AuthError, AuthOutcome};
use crate::apps::auth::services::{
    ChangePasswordService, LoginService, RegistrationService, SessionService,
};

pub struct AuthHandler {
    registration: RegistrationService,
    login: LoginService,
    sessions: SessionService,
    change_password: ChangePasswordService,
}

impl AuthHandler {
    pub fn new(
        registration: RegistrationService,
        login: LoginService,
        sessions: SessionService,
        change_password: ChangePasswordService,
    ) -> Self {
        Self {
            registration,
            login,
            sessions,
            change_password,
        }
    }

    /// Первое сообщение соединения: регистрация, вход или авторизация
    /// по токену. Возвращает идентичность и токен сессии
    /// (`None` у токена — для auth).
    pub async fn authenticate(&self, first: ClientMessage) -> Result<AuthOutcome, ErrorCode> {
        match first {
            ClientMessage::Auth { token, .. } => {
                match self.sessions.identity_by_token(&token).await {
                    Ok(Some(identity)) => Ok(AuthOutcome {
                        identity,
                        token: None,
                    }),
                    Ok(None) => Err(ErrorCode::Unauthenticated),
                    Err(error) => Err(map_auth_error("token lookup", error)),
                }
            }
            ClientMessage::Register {
                username, password, ..
            } => match self.registration.register(&username, &password).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => Err(map_auth_error("register", error)),
            },
            ClientMessage::Login {
                username, password, ..
            } => match self.login.login(&username, &password).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => Err(map_auth_error("login", error)),
            },
            _ => unreachable!("транспорт отфильтровывает первое сообщение"),
        }
    }

    /// Logout в рамках сессии: отозвать токен сессии соединения.
    /// Закрытие сокета — задача транспорта.
    pub async fn on_logout(&self, session_token: Option<&str>) {
        if let Some(token) = session_token {
            if let Err(error) = self.sessions.revoke(token).await {
                tracing::error!("logout: revoke session failed: {error}");
            }
        }
    }

    /// Смена пароля в рамках сессии: проверка текущего пароля,
    /// запись нового хэша и отзыв всех сессий пользователя.
    /// Закрытие сокета — задача транспорта.
    pub async fn on_change_password(
        &self,
        session_token: &str,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), ErrorCode> {
        match self
            .change_password
            .change(session_token, current_password, new_password)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => Err(map_auth_error("change password", error)),
        }
    }

    /// Действительна ли сессия соединения (не истекла, не отозвана).
    /// Транспорт проверяет это перед командами и периодически.
    pub async fn is_session_active(&self, token: &str) -> Result<bool, ErrorCode> {
        self.sessions
            .is_active(token)
            .await
            .map_err(|error| map_auth_error("session recheck", error))
    }

    /// Повторная аутентификация внутри сессии игнорируется.
    pub fn on_repeated_auth(&self) {
        tracing::debug!("ignoring repeated auth message");
    }
}

/// Сопоставить ошибку приложения с кодом протокола.
/// Внутренние ошибки логируются, клиенту уходит `Internal`.
fn map_auth_error(context: &str, error: AuthError) -> ErrorCode {
    match error {
        AuthError::InvalidUsername => ErrorCode::InvalidUsername,
        AuthError::InvalidPassword => ErrorCode::InvalidPassword,
        AuthError::UsernameTaken => ErrorCode::UsernameTaken,
        AuthError::BadPassword => ErrorCode::BadPassword,
        AuthError::Unauthenticated => ErrorCode::Unauthenticated,
        AuthError::UserMissing => {
            // Сессия есть, пользователя нет: состояние недостижимо
            // (внешний ключ), но обрабатываем детерминированно.
            tracing::error!("{context}: {error}");
            ErrorCode::Internal
        }
        AuthError::Hash(inner) => {
            tracing::error!("{context}: {inner}");
            ErrorCode::Internal
        }
        AuthError::Storage(inner) => {
            tracing::error!("{context}: {inner}");
            ErrorCode::Internal
        }
    }
}
