//! Хендлер комнат серверов-сообществ (`channels`): команды протокола
//! превращаются в вызовы сервиса; ответы уходят вызывающему, рассылки
//! — только действующим участникам сообщества через реестр соединений.
//! События рассылаются после commit (транзакция закрыта сервисом).

use std::sync::Arc;

use protocol::{ChannelInfo, ChannelType, ErrorCode, ServerMessage};

use crate::apps::audio::VoicePresence;
use crate::apps::channels::models::{ChannelError, ChannelRecord};
use crate::apps::channels::services::ChannelsService;
use crate::apps::chat::subscriptions::ChatSubscriptions;
use crate::infrastructure::connections::{ConnectionRegistry, OutMessage, SocketContext};

pub struct ChannelsHandler {
    service: ChannelsService,
    connections: Arc<ConnectionRegistry>,
    chat_subscriptions: Arc<ChatSubscriptions>,
    voice: Arc<VoicePresence>,
}

impl ChannelsHandler {
    pub fn new(
        service: ChannelsService,
        connections: Arc<ConnectionRegistry>,
        chat_subscriptions: Arc<ChatSubscriptions>,
        voice: Arc<VoicePresence>,
    ) -> Self {
        Self {
            service,
            connections,
            chat_subscriptions,
            voice,
        }
    }

    /// Список комнат сервера (только участник сообщества): клиент
    /// запрашивает его при выборе сервера.
    pub async fn on_list_channels(&self, ctx: &SocketContext, guild_id: u64) -> Vec<ServerMessage> {
        match self.service.list(ctx.user_id, guild_id).await {
            Ok(channels) => vec![ServerMessage::ChannelList {
                guild_id,
                channels: channels.into_iter().map(channel_to_info).collect(),
            }],
            Err(error) => vec![error_message(map_channel_error("list channels", error))],
        }
    }

    /// Создать комнату владельцем: ответ уходит создателю, остальным
    /// участникам сообщества — `ChannelCreated`.
    pub async fn on_create_channel(
        &self,
        ctx: &SocketContext,
        guild_id: u64,
        name: &str,
        channel_type: ChannelType,
    ) -> Vec<ServerMessage> {
        match self
            .service
            .create(ctx.user_id, guild_id, name, channel_type)
            .await
        {
            Ok(channel) => {
                self.broadcast_guild(
                    channel.guild_id,
                    Some(ctx.user_id),
                    ServerMessage::ChannelCreated {
                        channel: channel_to_info(channel.clone()),
                    },
                )
                .await;
                vec![ServerMessage::ChannelCreated {
                    channel: channel_to_info(channel),
                }]
            }
            Err(error) => vec![error_message(map_channel_error("create channel", error))],
        }
    }

    /// Переименовать комнату владельцем: событие уходит всем участникам
    /// сообщества, включая владельца (его список обновляется событием).
    pub async fn on_rename_channel(
        &self,
        ctx: &SocketContext,
        channel_id: u64,
        name: &str,
    ) -> Vec<ServerMessage> {
        match self.service.rename(ctx.user_id, channel_id, name).await {
            Ok((guild_id, name)) => {
                self.broadcast_guild(
                    guild_id,
                    None,
                    ServerMessage::ChannelRenamed {
                        guild_id,
                        channel_id,
                        name,
                    },
                )
                .await;
                vec![]
            }
            Err(error) => vec![error_message(map_channel_error("rename channel", error))],
        }
    }

    /// Удалить комнату владельцем: событие уходит всем участникам
    /// сообщества. История комнаты удалена вместе с ней (CASCADE):
    /// подписки на комнату снимаются, рассылка в неё прекращается.
    /// Голосовое присутствие канала зачищается: кадры канала больше
    /// не ретранслируются, участники чистят состояние по событию
    /// `channel_deleted`. Клиент обновляет выбор, если удалённая
    /// комната была открыта.
    pub async fn on_delete_channel(
        &self,
        ctx: &SocketContext,
        channel_id: u64,
    ) -> Vec<ServerMessage> {
        match self.service.delete(ctx.user_id, channel_id).await {
            Ok(guild_id) => {
                // Комната удалена: подписки чата сняты (история
                // удалена вместе с комнатой, восстановить чат нельзя),
                // голос канала зачищен (для текстового канала —
                // присутствие пуста, вызов безопасен).
                self.chat_subscriptions.remove_channel(channel_id);
                self.voice.remove_channel(channel_id);
                self.broadcast_guild(
                    guild_id,
                    None,
                    ServerMessage::ChannelDeleted {
                        guild_id,
                        channel_id,
                    },
                )
                .await;
                vec![]
            }
            Err(error) => vec![error_message(map_channel_error("delete channel", error))],
        }
    }

    /// Рассылка событиям комнат только действующим участникам:
    /// composition берётся из БД (членство независимо от подключения),
    /// адресатами — текущие соединения пользователей.
    async fn broadcast_guild(&self, guild_id: u64, except: Option<u64>, msg: ServerMessage) {
        match self.service.member_user_ids(guild_id).await {
            Ok(user_ids) => {
                for user_id in user_ids {
                    if Some(user_id) == except {
                        continue;
                    }
                    if let Some(tx) = self.connections.lookup(user_id) {
                        // Ограниченная очередь: при переполнении
                        // событие отбрасывается, состояние
                        // восстановится переподключением.
                        let _ = tx.try_send(OutMessage::Server(msg.clone()));
                    }
                }
            }
            // Сбой БД при рассылке не рвёт соединение: событие
            // не доставлено, состояние восстановится при переподключении.
            Err(error) => {
                tracing::error!("channel broadcast {guild_id}: {error}");
            }
        }
    }
}

fn error_message(code: ErrorCode) -> ServerMessage {
    ServerMessage::Error {
        code,
        request_id: None,
    }
}

fn channel_to_info(channel: ChannelRecord) -> ChannelInfo {
    ChannelInfo {
        id: channel.id,
        guild_id: channel.guild_id,
        name: channel.name,
        channel_type: channel.channel_type,
        position: channel.position,
    }
}

/// Сопоставить ошибку приложения с кодом протокола.
/// Внутренние ошибки логируются, клиенту уходит `Internal`.
fn map_channel_error(context: &str, error: ChannelError) -> ErrorCode {
    match error {
        ChannelError::InvalidChannelName => ErrorCode::InvalidChannelName,
        ChannelError::ChannelNameTaken => ErrorCode::ChannelNameTaken,
        ChannelError::ChannelNotFound => ErrorCode::ChannelNotFound,
        ChannelError::GuildNotFound => ErrorCode::GuildNotFound,
        ChannelError::NotGuildOwner => ErrorCode::NotGuildOwner,
        ChannelError::Storage(inner) => {
            tracing::error!("{context}: {inner}");
            ErrorCode::Internal
        }
    }
}
