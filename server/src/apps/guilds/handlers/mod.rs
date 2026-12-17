//! Хендлер серверов-сообществ: команды протокола превращаются
//! в вызовы сервиса; ответы уходят вызывающему, рассылки — только
//! действующим участникам сообщества через реестр соединений.
//! События рассылаются после commit (транзакция закрыта сервисом).

use std::sync::Arc;

use protocol::{ErrorCode, GuildInfo, GuildMember, InviteInfo, ServerMessage};

use crate::apps::audio::VoicePresence;
use crate::apps::guilds::models::{GuildError, GuildMemberRecord, GuildRecord, InviteRecord};
use crate::apps::guilds::services::GuildService;
use crate::infrastructure::connections::{ConnectionRegistry, OutMessage, SocketContext};

pub struct GuildHandler {
    service: GuildService,
    connections: Arc<ConnectionRegistry>,
    voice: Arc<VoicePresence>,
}

impl GuildHandler {
    pub fn new(
        service: GuildService,
        connections: Arc<ConnectionRegistry>,
        voice: Arc<VoicePresence>,
    ) -> Self {
        Self {
            service,
            connections,
            voice,
        }
    }

    /// Список своих серверов (после успешной авторизации клиент
    /// запрашивает его сам: восстановление состояния после reconnect).
    pub async fn on_list_guilds(&self, ctx: &SocketContext) -> Vec<ServerMessage> {
        match self.service.list_my_guilds(ctx.user_id).await {
            Ok(guilds) => vec![ServerMessage::GuildList {
                guilds: guilds.into_iter().map(guild_to_info).collect(),
            }],
            Err(error) => vec![error_message(map_guild_error("list guilds", error))],
        }
    }

    /// Создать сервер: создатель сразу становится владельцем
    /// и участником (одна транзакция).
    pub async fn on_create_guild(&self, ctx: &SocketContext, name: &str) -> Vec<ServerMessage> {
        match self.service.create(ctx.user_id, name).await {
            Ok(guild) => vec![ServerMessage::GuildCreated {
                guild: guild_to_info(guild),
            }],
            Err(error) => vec![error_message(map_guild_error("create guild", error))],
        }
    }

    /// Вступить по коду приглашения. При первом вступлении остальным
    /// участникам уходит `guild_member_joined`; повторное вступление
    /// рассылку не порождает.
    pub async fn on_join_guild(&self, ctx: &SocketContext, code: &str) -> Vec<ServerMessage> {
        match self.service.join(ctx.user_id, code).await {
            Ok(outcome) => {
                if outcome.was_new {
                    self.broadcast_guild(
                        outcome.guild.id,
                        Some(ctx.user_id),
                        ServerMessage::GuildMemberJoined {
                            guild_id: outcome.guild.id,
                            member: GuildMember {
                                user_id: ctx.user_id,
                                username: ctx.username.clone(),
                                is_owner: false,
                            },
                        },
                    )
                    .await;
                }
                vec![ServerMessage::GuildJoined {
                    guild: guild_to_info(outcome.guild),
                }]
            }
            Err(error) => vec![error_message(map_guild_error("join guild", error))],
        }
    }

    /// Список участников сервера: только участник сообщества.
    pub async fn on_list_members(&self, ctx: &SocketContext, guild_id: u64) -> Vec<ServerMessage> {
        match self.service.members(ctx.user_id, guild_id).await {
            Ok(members) => vec![ServerMessage::GuildMembers {
                guild_id,
                members: members.into_iter().map(member_to_proto).collect(),
            }],
            Err(error) => vec![error_message(map_guild_error("list members", error))],
        }
    }

    /// Переименование владельцем: событие уходит всем участникам,
    /// включая владельца (его список обновляется тем же событием).
    pub async fn on_rename_guild(
        &self,
        ctx: &SocketContext,
        guild_id: u64,
        name: &str,
    ) -> Vec<ServerMessage> {
        match self.service.rename(ctx.user_id, guild_id, name).await {
            Ok(guild) => {
                self.broadcast_guild(
                    guild.id,
                    None,
                    ServerMessage::GuildRenamed {
                        guild_id: guild.id,
                        name: guild.name,
                    },
                )
                .await;
                vec![]
            }
            Err(error) => vec![error_message(map_guild_error("rename guild", error))],
        }
    }

    /// Выход участника: покинувшему уходит `guild_left`, остальным —
    /// `guild_member_left`. Голос покинувшего зачищается: если его
    /// канал принадлежит уходящему сообществу, остальные участники
    /// канала получают `voice_peer_left`. Владелец получить отказ
    /// `OwnerCannotLeave`.
    pub async fn on_leave_guild(&self, ctx: &SocketContext, guild_id: u64) -> Vec<ServerMessage> {
        match self.service.leave(ctx.user_id, guild_id).await {
            Ok(()) => {
                // Членство снято: голос в каналах сообщества больше
                // не держим (кадры уходящего не ретранслируются).
                self.voice.remove_user_from_guild(guild_id, ctx.user_id);
                self.broadcast_guild(
                    guild_id,
                    None,
                    ServerMessage::GuildMemberLeft {
                        guild_id,
                        user_id: ctx.user_id,
                    },
                )
                .await;
                vec![ServerMessage::GuildLeft { guild_id }]
            }
            Err(error) => vec![error_message(map_guild_error("leave guild", error))],
        }
    }

    /// Создание приглашения владельцем: полный код виден только
    /// в этом ответе.
    pub async fn on_create_invite(&self, ctx: &SocketContext, guild_id: u64) -> Vec<ServerMessage> {
        match self.service.create_invite(ctx.user_id, guild_id).await {
            Ok((invite, code)) => vec![ServerMessage::InviteCreated {
                guild_id: invite.guild_id,
                invite_id: invite.id,
                code,
                expires_at: invite.expires_at,
            }],
            Err(error) => vec![error_message(map_guild_error("create invite", error))],
        }
    }

    /// Действующие приглашения сервера (без кодов): только владелец.
    pub async fn on_list_invites(&self, ctx: &SocketContext, guild_id: u64) -> Vec<ServerMessage> {
        match self.service.list_invites(ctx.user_id, guild_id).await {
            Ok(invites) => vec![ServerMessage::InviteList {
                guild_id,
                invites: invites.into_iter().map(invite_to_info).collect(),
            }],
            Err(error) => vec![error_message(map_guild_error("list invites", error))],
        }
    }

    /// Отзыв приглашения владельцем: уже вступившие участники
    /// остаются в сообществе.
    pub async fn on_revoke_invite(
        &self,
        ctx: &SocketContext,
        invite_id: u64,
    ) -> Vec<ServerMessage> {
        match self.service.revoke_invite(ctx.user_id, invite_id).await {
            Ok(()) => vec![ServerMessage::InviteRevoked { invite_id }],
            Err(error) => vec![error_message(map_guild_error("revoke invite", error))],
        }
    }

    /// Рассылка событиям сообщества только действующим участникам:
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
                tracing::error!("guild broadcast {guild_id}: {error}");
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

fn guild_to_info(guild: GuildRecord) -> GuildInfo {
    GuildInfo {
        id: guild.id,
        name: guild.name,
        owner_id: guild.owner_id,
    }
}

fn member_to_proto(member: GuildMemberRecord) -> GuildMember {
    GuildMember {
        user_id: member.user_id,
        username: member.username,
        is_owner: member.is_owner,
    }
}

fn invite_to_info(invite: InviteRecord) -> InviteInfo {
    InviteInfo {
        id: invite.id,
        guild_id: invite.guild_id,
        expires_at: invite.expires_at,
    }
}

/// Сопоставить ошибку приложения с кодом протокола.
/// Внутренние ошибки логируются, клиенту уходит `Internal`.
fn map_guild_error(context: &str, error: GuildError) -> ErrorCode {
    match error {
        GuildError::InvalidGuildName => ErrorCode::InvalidGuildName,
        GuildError::GuildNotFound => ErrorCode::GuildNotFound,
        GuildError::NotGuildOwner => ErrorCode::NotGuildOwner,
        GuildError::OwnerCannotLeave => ErrorCode::OwnerCannotLeave,
        GuildError::InviteNotFound => ErrorCode::InviteNotFound,
        GuildError::InviteExpired => ErrorCode::InviteExpired,
        GuildError::Storage(inner) => {
            tracing::error!("{context}: {inner}");
            ErrorCode::Internal
        }
    }
}
