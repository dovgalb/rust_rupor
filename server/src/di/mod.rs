//! DI-контейнер: сборка всех слоёв сервера в одном месте.
//!
//! Ресурсы процесса (БД, реестр соединений, голосовое присутствие,
//! рейт-лимитер) и хендлеры команд — публичные поля. Внутренние
//! компоненты (сервисы, репозитории, Unit of Work) принадлежат
//! хендлерам и наружу не выдаются: весь контейнер в сервисы не
//! передаётся.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::apps::audio::{AudioHandler, VoicePresence};
use crate::apps::auth::{
    AuthHandler, AuthUnitOfWork, ChangePasswordService, LoginService, RegistrationService,
    SessionRepository, SessionService, UserRepository,
};
use crate::apps::channels::{
    ChannelRepository, ChannelsHandler, ChannelsService, RoomRepository, RoomsHandler, RoomsService,
};
use crate::apps::chat::repositories::MessageRepository;
use crate::apps::chat::services::ChatService;
use crate::apps::chat::uow::ChatUnitOfWork;
use crate::apps::chat::{ChatHandler, ChatSubscriptions, SendRateLimiter};
use crate::apps::guilds::{
    GuildHandler, GuildRepository, GuildService, GuildUnitOfWork, InviteRepository,
    MembershipRepository,
};
use crate::constants::{
    AUTH_FAILURE_WINDOW, AUTH_MAX_FAILURES, CHAT_SEND_MAX, CHAT_SEND_WINDOW,
    DEFAULT_SESSION_RECHECK, DEFAULT_SESSION_TTL,
};
use crate::infrastructure::clock::{Clock, SystemClock};
use crate::infrastructure::connections::ConnectionRegistry;
use crate::infrastructure::db::{Db, DbError};
use crate::infrastructure::rate_limit::RateLimiter;

/// Настройки сессий и антибрутфорса. Дефолты — из констант сервера;
/// тесты подменяют часы и срок жизни, проверяя истечение без ожидания.
#[derive(Clone)]
pub struct SessionSettings {
    /// Срок действия сессии: новые сессии получают `expires_at`
    /// от момента создания.
    pub ttl: Duration,
    /// Интервал повторной проверки сессии на активном сокете.
    pub recheck: Duration,
    /// Источник unix-времени сервера.
    pub clock: Arc<dyn Clock>,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_SESSION_TTL,
            recheck: DEFAULT_SESSION_RECHECK,
            clock: Arc::new(SystemClock),
        }
    }
}

pub struct ServerContainer {
    /// База данных: пул и миграции. Ресурс процесса.
    pub db: Db,
    /// Реестр активных соединений. Ресурс процесса: общий между
    /// транспортом и рассылками приложений (события сообществ).
    pub connections: Arc<ConnectionRegistry>,
    /// Ограничение частоты неудачных попыток аутентификации по IP.
    pub rate_limit: RateLimiter,
    /// Голосовое присутствие: комнаты, участники, mute, ретрансляция кадров.
    pub voice: Arc<VoicePresence>,
    /// Реестр подписок чата: онлайн-состояние процесса. Транспорт
    /// использует его для очистки при закрытии соединения, хендлеры
    /// чата и комнат — для рассылок и очистки при удалении комнаты.
    pub chat_subscriptions: Arc<ChatSubscriptions>,
    /// Хендлер первого сообщения: регистрация, вход, авторизация по токену.
    pub auth: AuthHandler,
    /// Хендлер команд старых комнат: создание, вход, выход.
    pub rooms: RoomsHandler,
    /// Хендлер серверов-сообществ: членства, участники, приглашения.
    pub guilds: GuildHandler,
    /// Хендлер комнат серверов-сообществ: список, создание,
    /// переименование, удаление.
    pub channels: ChannelsHandler,
    /// Хендлер текстового чата комнат: подписка, отправка сообщений,
    /// история страницами.
    pub chat: ChatHandler,
    /// Хендлер голосовых команд и кадров: mute, ретрансляция.
    pub audio: AudioHandler,
    /// Интервал повторной проверки сессии на активном сокете
    /// (транспорт использует его в цикле соединения).
    pub session_recheck: Duration,
}

impl ServerContainer {
    /// Единственная точка входа: подключиться к SQLite (создать при
    /// необходимости), наложить миграции и собрать все слои
    /// с настройками сессий по умолчанию.
    pub async fn connect(db_path: &Path) -> Result<Self, DbError> {
        Self::connect_with(db_path, SessionSettings::default()).await
    }

    /// То же, что [`connect`](Self::connect), с настраиваемыми
    /// сроками сессий и часами (тесты истечения).
    pub async fn connect_with(db_path: &Path, settings: SessionSettings) -> Result<Self, DbError> {
        Ok(Self::from_db_with(Db::connect(db_path).await?, settings))
    }

    /// Собрать слои из готовой базы данных с настройками по умолчанию.
    pub fn from_db(db: Db) -> Self {
        Self::from_db_with(db, SessionSettings::default())
    }

    /// Собрать слои из готовой базы данных и заданных настроек
    /// сессий. Тесты могут передать собственный пул и подменное время.
    pub fn from_db_with(db: Db, settings: SessionSettings) -> Self {
        let users = UserRepository;
        let sessions = SessionRepository;
        let rooms = RoomRepository;

        // Unit of Work общий для регистрации и смены пароля:
        // клонируется дёшево (пул и unit-репозитории внутри).
        let uow = AuthUnitOfWork::new(db.clone(), users, sessions);
        let registration =
            RegistrationService::new(uow.clone(), settings.clock.clone(), settings.ttl);
        let login = LoginService::new(
            db.clone(),
            users,
            sessions,
            settings.clock.clone(),
            settings.ttl,
        );
        let session_service =
            SessionService::new(db.clone(), users, sessions, settings.clock.clone());
        let change_password =
            ChangePasswordService::new(db.clone(), users, sessions, uow, settings.clock.clone());

        let voice = Arc::new(VoicePresence::new());
        let connections = Arc::new(ConnectionRegistry::new());

        // Часы сервера: используются сервисами (время записей) и
        // хендлером чата (время сообщения задаёт сервер).
        let clock = settings.clock.clone();

        // Серверы-сообщества: репозитории, UoW (сообщество + членство
        // владельца + стартовая пара комнат одной транзакцией) и
        // сервис с проверками прав. Рассылки используют общий
        // реестр соединений.
        let guild_records = GuildRepository;
        let memberships = MembershipRepository;
        let invites = InviteRepository;
        let channel_records = ChannelRepository;
        let guild_uow = GuildUnitOfWork::new(
            db.clone(),
            guild_records,
            memberships,
            invites,
            channel_records,
        );
        let guild_service = GuildService::new(
            db.clone(),
            guild_records,
            memberships,
            invites,
            guild_uow,
            clock.clone(),
        );
        let guilds = GuildHandler::new(guild_service, Arc::clone(&connections));

        // Реестр подписок чата: онлайн-состояние процесса. Разделяется
        // с хендлером чата (рассылки) и хендлером комнат (очистка
        // подписок при удалении комнаты).
        let chat_subscriptions = Arc::new(ChatSubscriptions::new());

        // Комнаты серверов-сообществ: список, создание, переименование
        // и удаление владельцем; рассылки — участникам сообщества.
        let channels_service =
            ChannelsService::new(db.clone(), guild_records, memberships, channel_records);
        let channels = ChannelsHandler::new(
            channels_service,
            Arc::clone(&connections),
            Arc::clone(&chat_subscriptions),
        );

        // Текстовый чат комнат: репозиторий сообщений, UoW отправки
        // (проверка доступа + идемпотентность + запись одной
        // транзакцией) и сервис. Частотный лимит отправки —
        // in-memory состояние процесса.
        let messages = MessageRepository;
        let chat_uow = ChatUnitOfWork::new(db.clone(), channel_records, memberships, messages);
        let chat = ChatHandler::new(
            ChatService::new(chat_uow),
            Arc::clone(&chat_subscriptions),
            Arc::new(SendRateLimiter::new(CHAT_SEND_WINDOW, CHAT_SEND_MAX)),
            Arc::clone(&connections),
            clock,
        );

        Self {
            db: db.clone(),
            connections,
            rate_limit: RateLimiter::new(AUTH_FAILURE_WINDOW, AUTH_MAX_FAILURES),
            voice: voice.clone(),
            chat_subscriptions: chat_subscriptions.clone(),
            auth: AuthHandler::new(registration, login, session_service, change_password),
            rooms: RoomsHandler::new(RoomsService::new(db, rooms), voice.clone()),
            guilds,
            channels,
            chat,
            audio: AudioHandler::new(voice),
            session_recheck: settings.recheck,
        }
    }
}
