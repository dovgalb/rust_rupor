//! Unit of Work отправки сообщения чата.
//!
//! Проверка комнаты (существует и текстовая), членства автора,
//! проверки ключа запроса и записи — одна транзакция: решение
//! принимается по согласованному снимку данных, конкурентные отправки
//! с одним ключом выстраиваются в очередь за lock'ом записи
//! (`BEGIN IMMEDIATE`). События рассылаются после commit — это
//! задача хендлера.

use crate::apps::channels::repositories::ChannelRepository;
use crate::apps::chat::models::{ChatError, SendStorageOutcome};
use crate::apps::chat::repositories::MessageRepository;
use crate::apps::guilds::repositories::MembershipRepository;
use crate::infrastructure::db::Db;

#[derive(Clone)]
pub struct ChatUnitOfWork {
    db: Db,
    channels: ChannelRepository,
    memberships: MembershipRepository,
    messages: MessageRepository,
}

/// Результат отправки: идентификатор сообщества комнаты (нужен
/// хендлеру для фильтрации рассылки по участникам) и исход записи.
pub struct SendResult {
    pub guild_id: u64,
    pub outcome: SendStorageOutcome,
}

impl ChatUnitOfWork {
    pub fn new(
        db: Db,
        channels: ChannelRepository,
        memberships: MembershipRepository,
        messages: MessageRepository,
    ) -> Self {
        Self {
            db,
            channels,
            memberships,
            messages,
        }
    }

    /// Отправить сообщение одной транзакцией: комната существует
    /// и текстовая, автор — участник сообщества, ключ запроса
    /// проверен, запись выполнена.
    ///
    /// Идемпотентность: ключ «автор + request_id» уже есть —
    /// прежний текст совпадает, возвращается [SendStorageOutcome::Existing]
    /// (без новой записи); текст отличается —
    /// [ChatError::RequestIdConflict] (ключ принадлежит прежнему
    /// сообщению). Комната не текстовая — [ChatError::NotTextChannel];
    /// комнаты или членства нет — [ChatError::ChannelNotFound] /
    /// [ChatError::GuildNotFound] (единые коды: чужое не раскрывается).
    ///
    /// `BEGIN IMMEDIATE`: конкурентные отправки выстраиваются в
    /// очередь за lock'ом записи, снимок данных согласован
    /// (тот же приём, что в [crate::apps::guilds::uow::GuildUnitOfWork]).
    pub async fn send(
        &self,
        user_id: u64,
        channel_id: u64,
        request_id: &str,
        text: &str,
        now_secs: i64,
    ) -> Result<SendResult, ChatError> {
        let mut tx = self
            .db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|e| ChatError::Storage(e.into()))?;

        let outcome = self
            .send_inner(&mut tx, user_id, channel_id, request_id, text, now_secs)
            .await;

        match outcome {
            Ok(send_result) => {
                tx.commit()
                    .await
                    .map_err(|e| ChatError::Storage(e.into()))?;
                Ok(send_result)
            }
            // Отказ: транзакция откатывается, в БД не остаётся
            // ни записи, ни побочных изменений; событий нет.
            Err(error) => {
                tx.rollback()
                    .await
                    .map_err(|e| ChatError::Storage(e.into()))?;
                Err(error)
            }
        }
    }

    async fn send_inner(
        &self,
        tx: &mut sqlx::sqlite::SqliteTransaction<'_>,
        user_id: u64,
        channel_id: u64,
        request_id: &str,
        text: &str,
        now_secs: i64,
    ) -> Result<SendResult, ChatError> {
        // Комната существует: единый код с «нет доступа».
        let channel = self
            .channels
            .find_by_id(&mut **tx, channel_id)
            .await
            .map_err(ChatError::Storage)?
            .ok_or(ChatError::ChannelNotFound)?;
        if channel.channel_type != protocol::ChannelType::Text {
            return Err(ChatError::NotTextChannel);
        }

        // Автор — участник сообщества комнаты: единый код.
        if !self
            .memberships
            .contains(&mut **tx, channel.guild_id, user_id)
            .await
            .map_err(ChatError::Storage)?
        {
            return Err(ChatError::GuildNotFound);
        }

        // Ключ запроса: прежняя отправка того же автора.
        if let Some(existing) = self
            .messages
            .find_by_request(&mut **tx, user_id, request_id)
            .await
            .map_err(ChatError::Storage)?
        {
            return Ok(SendResult {
                guild_id: channel.guild_id,
                outcome: if existing.text == text {
                    SendStorageOutcome::Existing(existing)
                } else {
                    // Ключ принадлежит прежнему сообщению с другим
                    // текстом: повтор отклоняется, запись не меняется.
                    return Err(ChatError::RequestIdConflict);
                },
            });
        }

        let record = self
            .messages
            .insert(&mut **tx, channel_id, user_id, request_id, text, now_secs)
            .await?;
        Ok(SendResult {
            guild_id: channel.guild_id,
            outcome: SendStorageOutcome::Inserted(record),
        })
    }

    /// Максимальный ID сообщения комнаты (0 — сообщений нет):
    /// курсор подписки. Вызывается вне транзакции: подписка
    /// регистрируется в реестре до чтения курсора, поэтому
    /// сообщения после регистрации приходят рассылкой.
    pub async fn latest_message_id(&self, channel_id: u64) -> Result<u64, ChatError> {
        self.messages
            .max_id(self.db.pool(), channel_id)
            .await
            .map_err(ChatError::Storage)
    }

    /// Страница истории комнаты: проверка доступа выполняется
    /// сервисом до вызова, репозиторий — только выборка.
    pub async fn page(
        &self,
        channel_id: u64,
        before_id: Option<u64>,
        after_id: Option<u64>,
        limit: u64,
    ) -> Result<Vec<crate::apps::chat::models::ChatMessageRecord>, ChatError> {
        self.messages
            .page(self.db.pool(), channel_id, before_id, after_id, limit)
            .await
            .map_err(ChatError::Storage)
    }

    /// Проверка доступа к чату комнаты: комната существует,
    /// текстовая, пользователь — участник её сообщества.
    /// Возвращает `guild_id` комнаты. Используется при подписке
    /// и чтении истории; при каждой записи проверку выполняет
    /// [ChatUnitOfWork::send] в той же транзакции.
    pub async fn ensure_text_channel_access(
        &self,
        user_id: u64,
        channel_id: u64,
    ) -> Result<u64, ChatError> {
        let channel = self
            .channels
            .find_by_id(self.db.pool(), channel_id)
            .await
            .map_err(ChatError::Storage)?
            .ok_or(ChatError::ChannelNotFound)?;
        if channel.channel_type != protocol::ChannelType::Text {
            return Err(ChatError::NotTextChannel);
        }
        if !self
            .memberships
            .contains(self.db.pool(), channel.guild_id, user_id)
            .await
            .map_err(ChatError::Storage)?
        {
            return Err(ChatError::GuildNotFound);
        }
        Ok(channel.guild_id)
    }

    /// Идентификаторы участников сообщества комнаты: фильтрация
    /// рассылки (выход из сообщества прекращает доставку).
    pub async fn member_user_ids(&self, guild_id: u64) -> Result<Vec<u64>, ChatError> {
        let members = self
            .memberships
            .list_members(self.db.pool(), guild_id)
            .await
            .map_err(ChatError::Storage)?;
        Ok(members.into_iter().map(|m| m.user_id).collect())
    }
}
