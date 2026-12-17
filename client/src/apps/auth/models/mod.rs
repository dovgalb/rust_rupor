//! Модели приложения авторизации: сохранённые учётные данные.

mod credentials;

pub use credentials::{CredentialsError, SavedCredentials, CREDENTIALS_VERSION};
