//! Хендлер приложения аутентификации: первое сообщение соединения
//! (register/login/auth), logout и сопоставление ошибок предметной
//! области с кодами ошибок протокола.

use protocol::{ClientMessage, ErrorCode};

use crate::apps::auth::models::{AuthError, AuthOutcome};
use crate::apps::auth::services::{LoginService, RegistrationService, SessionService};

pub struct AuthHandler {
    registration: RegistrationService,
    login: LoginService,
    sessions: SessionService,
}

impl AuthHandler {
    pub fn new(
        registration: RegistrationService,
        login: LoginService,
        sessions: SessionService,
    ) -> Self {
        Self {
            registration,
            login,
            sessions,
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
