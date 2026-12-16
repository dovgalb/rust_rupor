//! Сценарии текстового чата комнат сообществ: отправка сообщения
//! (валидация + транзакция), чтение истории, курсор подписки.
//! Доступ проверяется здесь и в Unit of Work отправки: операция
//! возможна только участнику сообщества в текстовой комнате.
//! Автор и время записи задаёт сервер, данные запроса им не доверяют.

use crate::apps::chat::models::{ChatError, ChatMessageRecord, SendStorageOutcome};
use crate::apps::chat::uow::ChatUnitOfWork;

pub struct ChatService {
    uow: ChatUnitOfWork,
}

impl ChatService {
    pub fn new(uow: ChatUnitOfWork) -> Self {
        Self { uow }
    }

    /// Отправить сообщение в текстовую комнату. Текст нормализуется
    /// (trim: значимых пробелов по краям нет, переносы строк
    /// сохранены) и проходит валидацию протокола; автор и время
    /// задаёт сервер. Повтор запроса с тем же `request_id` и тем же
    /// текстом возвращает прежнее сообщение без новой записи.
    pub async fn send(
        &self,
        user_id: u64,
        channel_id: u64,
        request_id: &str,
        text: &str,
        now_secs: i64,
    ) -> Result<(u64, SendStorageOutcome), ChatError> {
        protocol::validate_request_id(request_id).map_err(|_| ChatError::InvalidRequestId)?;
        let text = text.trim();
        protocol::validate_message_text(text).map_err(|code| match code {
            protocol::ErrorCode::EmptyMessage => ChatError::EmptyMessage,
            protocol::ErrorCode::MessageTooLong => ChatError::MessageTooLong,
            protocol::ErrorCode::InvalidMessageText => ChatError::InvalidMessageText,
            // недостижимо: validate_request_id отдельно.
            _ => ChatError::InvalidRequestId,
        })?;

        let result = self
            .uow
            .send(user_id, channel_id, request_id, text, now_secs)
            .await?;
        Ok((result.guild_id, result.outcome))
    }

    /// Проверка доступа к чату комнаты при подписке: комната
    /// существует, текстовая, пользователь — участник сообщества.
    pub async fn ensure_subscribe_access(
        &self,
        user_id: u64,
        channel_id: u64,
    ) -> Result<(), ChatError> {
        self.uow
            .ensure_text_channel_access(user_id, channel_id)
            .await?;
        Ok(())
    }

    /// Максимальный ID сообщения комнаты на момент подписки
    /// (0 — сообщений нет): курсор, с которого клиент читает историю.
    pub async fn latest_message_id(&self, channel_id: u64) -> Result<u64, ChatError> {
        self.uow.latest_message_id(channel_id).await
    }

    /// Страница истории комнаты. Проверка доступа — при каждом
    /// чтении (выход из сообщества прекращает чтение сразу).
    /// Курсоры `before_id`/`after_id` взаимоисключающие, размер
    /// страницы — `1..=HISTORY_PAGE_MAX`; эти проверки выполняет
    /// хендлер (форма запроса), здесь — только доступ и выборка.
    pub async fn history(
        &self,
        user_id: u64,
        channel_id: u64,
        before_id: Option<u64>,
        after_id: Option<u64>,
        limit: u32,
    ) -> Result<Vec<ChatMessageRecord>, ChatError> {
        self.uow
            .ensure_text_channel_access(user_id, channel_id)
            .await?;
        self.uow
            .page(channel_id, before_id, after_id, limit as u64)
            .await
    }

    /// Идентификаторы участников сообщества комнаты: фильтрация
    /// рассылки нового сообщения.
    pub async fn member_user_ids(&self, guild_id: u64) -> Result<Vec<u64>, ChatError> {
        self.uow.member_user_ids(guild_id).await
    }
}
