//! Хендлер текстового чата: команды протокола превращаются в вызовы
//! сервиса и реестра подписок. Ответы уходят вызывающему, рассылка
//! нового сообщения — подписчикам комнаты после commit (публикуются
//! только сохранённые сообщения).
//!
//! Порядок «ответ → рассылка» для автора детерминирован: подтверждение
//! входит в ответ текущей итерации цикла соединения, рассылка
//! приходит через очередь сокета позже.
//!
//! Ограничение очередей: `try_send` в ограниченный канал сокета —
//! при переполнении событие отбрасывается с логом. Восстановление
//! медленного клиента: повторная загрузка истории по курсору ID
//! (`load_channel_history` с `after_id`), пропущенные сообщения
//! догружаются страницами.

use std::collections::HashSet;
use std::sync::Arc;

use protocol::{ChatMessage, ErrorCode, ServerMessage, HISTORY_PAGE_MAX};

use crate::apps::chat::models::{ChatError, ChatMessageRecord, SendStorageOutcome};
use crate::apps::chat::rate::SendRateLimiter;
use crate::apps::chat::services::ChatService;
use crate::apps::chat::subscriptions::ChatSubscriptions;
use crate::infrastructure::clock::Clock;
use crate::infrastructure::connections::{ConnectionRegistry, OutMessage, SocketContext};

pub struct ChatHandler {
    service: ChatService,
    subscriptions: Arc<ChatSubscriptions>,
    rate_limiter: Arc<SendRateLimiter>,
    connections: Arc<ConnectionRegistry>,
    clock: Arc<dyn Clock>,
}

impl ChatHandler {
    pub fn new(
        service: ChatService,
        subscriptions: Arc<ChatSubscriptions>,
        rate_limiter: Arc<SendRateLimiter>,
        connections: Arc<ConnectionRegistry>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            service,
            subscriptions,
            rate_limiter,
            connections,
            clock,
        }
    }

    /// Подписка на комнату: доступ проверяется (участник сообщества,
    /// текстовая комната), затем запись в реестр и только потом
    /// курсор `latest_message_id`. Порядок исключает разрыв между
    /// подпиской и чтением истории: сообщение, сохранённое до
    /// регистрации подписки, попало бы в курсор; сохранённое после —
    /// доедет рассылкой (подписка уже зарегистрирована).
    pub async fn on_subscribe(&self, ctx: &SocketContext, channel_id: u64) -> Vec<ServerMessage> {
        if let Err(error) = self
            .service
            .ensure_subscribe_access(ctx.user_id, channel_id)
            .await
        {
            return vec![error_message(map_chat_error("subscribe", error), None)];
        }

        self.subscriptions
            .subscribe(channel_id, ctx.user_id, ctx.generation);
        match self.service.latest_message_id(channel_id).await {
            Ok(latest_message_id) => vec![ServerMessage::ChannelSubscribed {
                channel_id,
                latest_message_id,
            }],
            Err(error) => {
                // Сбой чтения курсора: подписка откатывается,
                // клиент остаётся вне рассылки.
                self.subscriptions.unsubscribe(channel_id, ctx.user_id);
                vec![error_message(
                    map_chat_error("subscribe cursor", error),
                    None,
                )]
            }
        }
    }

    /// Отписка от комнаты: идемпотентна и не проверяет доступ —
    /// отписаться можно всегда, ответ не требуется.
    pub async fn on_unsubscribe(&self, ctx: &SocketContext, channel_id: u64) -> Vec<ServerMessage> {
        self.subscriptions.unsubscribe(channel_id, ctx.user_id);
        vec![]
    }

    /// Отправка сообщения: частотный лимит, валидация и запись в
    /// транзакции (Unit of Work), затем рассылка подписчикам.
    ///
    /// Автор и время задаёт сервером; повтор запроса с тем же
    /// `request_id` и тем же текстом возвращает прежнее сообщение
    /// (`chat_message_sent`) без новой записи и рассылки; повтор
    /// с другим текстом отклоняется `request_id_conflict`. Все
    /// ошибки отправки привязаны к запросу (`request_id`).
    pub async fn on_send(
        &self,
        ctx: &SocketContext,
        channel_id: u64,
        request_id: &str,
        text: &str,
    ) -> Vec<ServerMessage> {
        // Частотный лимит отправки: считаются все попытки, дошедшие
        // до лимитера; соединение остаётся живым.
        if !self.rate_limiter.try_send(ctx.user_id) {
            return vec![error_message(
                ErrorCode::TooManyRequests,
                Some(request_id.to_string()),
            )];
        }

        match self
            .service
            .send(
                ctx.user_id,
                channel_id,
                request_id,
                text,
                self.clock.now_secs(),
            )
            .await
        {
            Ok((guild_id, SendStorageOutcome::Inserted(record))) => {
                let message = message_to_protocol(record);
                // Рассылка после commit: публикуется только
                // сохранённое сообщение.
                self.broadcast_posted(guild_id, channel_id, &message).await;
                vec![ServerMessage::ChatMessageSent {
                    request_id: request_id.to_string(),
                    message,
                }]
            }
            Ok((_, SendStorageOutcome::Existing(record))) => {
                // Идемпотентный повтор: без новой записи и рассылки.
                vec![ServerMessage::ChatMessageSent {
                    request_id: request_id.to_string(),
                    message: message_to_protocol(record),
                }]
            }
            Err(error) => vec![error_message(
                map_chat_error("send", error),
                Some(request_id.to_string()),
            )],
        }
    }

    /// Загрузка истории страницый по курсору стабильных ID:
    /// форма запроса проверяется здесь (курсоры взаимоисключающие,
    /// размер страницы в диапазоне), доступ — сервисом при каждом
    /// чтении.
    pub async fn on_history(
        &self,
        ctx: &SocketContext,
        channel_id: u64,
        before_id: Option<u64>,
        after_id: Option<u64>,
        limit: u32,
    ) -> Vec<ServerMessage> {
        if before_id.is_some() && after_id.is_some() || limit == 0 || limit > HISTORY_PAGE_MAX {
            return vec![error_message(ErrorCode::InvalidHistoryQuery, None)];
        }

        match self
            .service
            .history(ctx.user_id, channel_id, before_id, after_id, limit)
            .await
        {
            Ok(records) => vec![ServerMessage::ChannelHistory {
                channel_id,
                messages: records.into_iter().map(message_to_protocol).collect(),
            }],
            Err(error) => vec![error_message(map_chat_error("history", error), None)],
        }
    }

    /// Рассылка нового сообщения подписчикам комнаты после commit.
    /// Фильтры доставки:
    /// - членство в сообществе (выход из сообщества прекращает
    ///   доставку — проверка при каждой рассылке);
    /// - поколение соединения (вытесненный сокет не получает
    ///   события, даже если его очередь переполнена и kick не дошёл);
    /// - ограниченная очередь: при переполнении событие отбрасывается,
    ///   клиент восстанавливается загрузкой истории по курсору ID.
    async fn broadcast_posted(&self, guild_id: u64, channel_id: u64, message: &ChatMessage) {
        let subscribers = self.subscriptions.subscribers(channel_id);
        if subscribers.is_empty() {
            return;
        }

        let members: HashSet<u64> = match self.service.member_user_ids(guild_id).await {
            Ok(user_ids) => user_ids.into_iter().collect(),
            // Сбой БД при рассылке не рвёт соединение: событие не
            // доставлено, состояние восстановится загрузкой истории.
            Err(error) => {
                tracing::error!("chat broadcast {channel_id}: {error}");
                return;
            }
        };

        for (user_id, generation) in subscribers {
            if !members.contains(&user_id) {
                continue;
            }
            if self.connections.generation_of(user_id) != Some(generation) {
                continue;
            }
            let Some(tx) = self.connections.lookup(user_id) else {
                continue;
            };
            if tx
                .try_send(OutMessage::Server(ServerMessage::ChatMessagePosted {
                    message: message.clone(),
                }))
                .is_err()
            {
                tracing::warn!(
                    user_id,
                    channel_id,
                    "chat queue full: event dropped, client recovers via history"
                );
            }
        }
    }
}

fn error_message(code: ErrorCode, request_id: Option<String>) -> ServerMessage {
    ServerMessage::Error { code, request_id }
}

fn message_to_protocol(record: ChatMessageRecord) -> ChatMessage {
    ChatMessage {
        id: record.id,
        channel_id: record.channel_id,
        author_id: record.author_id,
        author_name: record.author_name,
        text: record.text,
        sent_at: record.sent_at,
    }
}

/// Сопоставить ошибку приложения с кодом протокола.
/// Внутренние ошибки логируются, клиенту уходит `Internal`.
fn map_chat_error(context: &str, error: ChatError) -> ErrorCode {
    match error {
        ChatError::EmptyMessage => ErrorCode::EmptyMessage,
        ChatError::MessageTooLong => ErrorCode::MessageTooLong,
        ChatError::InvalidMessageText => ErrorCode::InvalidMessageText,
        ChatError::InvalidRequestId => ErrorCode::InvalidRequestId,
        ChatError::RequestIdConflict => ErrorCode::RequestIdConflict,
        ChatError::InvalidHistoryQuery => ErrorCode::InvalidHistoryQuery,
        ChatError::NotTextChannel => ErrorCode::NotTextChannel,
        ChatError::ChannelNotFound => ErrorCode::ChannelNotFound,
        ChatError::GuildNotFound => ErrorCode::GuildNotFound,
        ChatError::TooManyRequests => ErrorCode::TooManyRequests,
        ChatError::Storage(inner) => {
            tracing::error!("{context}: {inner}");
            ErrorCode::Internal
        }
    }
}
