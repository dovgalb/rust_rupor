//! DI-контейнер: сборка всех слоёв сервера в одном месте.
//!
//! Ресурсы процесса (БД, реестр соединений, голосовое присутствие)
//! и хендлеры команд — публичные поля. Внутренние компоненты (сервисы,
//! репозитории, Unit of Work) принадлежат хендлерам и наружу не выдаются:
//! весь контейнер в сервисы не передаётся.

use std::path::Path;
use std::sync::Arc;

use crate::apps::audio::{AudioHandler, VoicePresence};
use crate::apps::auth::{
    AuthHandler, AuthUnitOfWork, LoginService, RegistrationService, SessionRepository,
    SessionService, UserRepository,
};
use crate::apps::channels::{RoomRepository, RoomsHandler, RoomsService};
use crate::infrastructure::connections::ConnectionRegistry;
use crate::infrastructure::db::{Db, DbError};

pub struct ServerContainer {
    /// База данных: пул и миграции. Ресурс процесса.
    pub db: Db,
    /// Реестр активных соединений. Ресурс процесса.
    pub connections: ConnectionRegistry,
    /// Голосовое присутствие: комнаты, участники, mute, ретрансляция кадров.
    pub voice: Arc<VoicePresence>,
    /// Хендлер первого сообщения: регистрация, вход, авторизация по токену.
    pub auth: AuthHandler,
    /// Хендлер команд старых комнат: создание, вход, выход.
    pub rooms: RoomsHandler,
    /// Хендлер голосовых команд и кадров: mute, ретрансляция.
    pub audio: AudioHandler,
}

impl ServerContainer {
    /// Единственная точка входа: подключиться к SQLite (создать при
    /// необходимости), наложить миграции и собрать все слои.
    /// Используется и бинарником, и тестами.
    pub async fn connect(db_path: &Path) -> Result<Self, DbError> {
        Ok(Self::from_db(Db::connect(db_path).await?))
    }

    /// Собрать слои из готовой базы данных. Тесты могут передать
    /// собственный пул с нужными настройками.
    pub fn from_db(db: Db) -> Self {
        let users = UserRepository;
        let sessions = SessionRepository;
        let rooms = RoomRepository;

        let registration =
            RegistrationService::new(AuthUnitOfWork::new(db.clone(), users, sessions));
        let login = LoginService::new(db.clone(), users, sessions);
        let session_service = SessionService::new(db.clone(), users, sessions);

        let voice = Arc::new(VoicePresence::new());

        Self {
            db: db.clone(),
            connections: ConnectionRegistry::new(),
            voice: voice.clone(),
            auth: AuthHandler::new(registration, login, session_service),
            rooms: RoomsHandler::new(RoomsService::new(db, rooms), voice.clone()),
            audio: AudioHandler::new(voice),
        }
    }
}
