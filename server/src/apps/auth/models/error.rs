//! Ошибки предметной области аутентификации.
//! Хендлер приложения сопоставляет их с кодами ошибок протокола.

use crate::apps::auth::security::SecurityError;
use crate::infrastructure::db::DbError;

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("username does not pass validation")]
    InvalidUsername,
    #[error("password does not pass validation")]
    InvalidPassword,
    #[error("username is already taken")]
    UsernameTaken,
    #[error("bad username or password")]
    BadPassword,
    #[error("session token is not valid")]
    Unauthenticated,
    #[error("user no longer exists")]
    UserMissing,
    #[error("failed to hash password: {0}")]
    Hash(#[from] SecurityError),
    #[error("storage failure: {0}")]
    Storage(#[from] DbError),
}
