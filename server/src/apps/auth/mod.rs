//! Приложение аутентификации: регистрация, вход, сессии.

pub mod handlers;
pub mod models;
pub mod repositories;
pub mod security;
pub mod services;
pub mod uow;

pub use handlers::AuthHandler;
pub use models::{AuthError, AuthOutcome, Identity};
pub use repositories::{SessionRepository, UserRepository};
pub use services::{ChangePasswordService, LoginService, RegistrationService, SessionService};
pub use uow::AuthUnitOfWork;
