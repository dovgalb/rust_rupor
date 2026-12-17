//! Хендлер приложения голоса: вход в голосовой канал сообщества,
//! выход, mute и бинарные кадры.
//!
//! Проверки доступа к каналу (существование, членство, тип) выполняет
//! хендлер по данным БД — присутствие работает только с онлайн-состоянием.
//! Ответы протокола формируются здесь: вход — состояние канала,
//! остальные команды молчаливы (рассылку выполняет присутствие).

use std::sync::Arc;

use protocol::{ChannelType, ErrorCode, ServerMessage};

use crate::apps::audio::models::PresenceError;
use crate::apps::audio::presence::VoicePresence;
use crate::apps::channels::repositories::ChannelRepository;
use crate::apps::guilds::repositories::MembershipRepository;
use crate::infrastructure::connections::SocketContext;
use crate::infrastructure::db::Db;

pub struct AudioHandler {
    db: Db,
    channels: ChannelRepository,
    memberships: MembershipRepository,
    voice: Arc<VoicePresence>,
}

impl AudioHandler {
    pub fn new(
        db: Db,
        channels: ChannelRepository,
        memberships: MembershipRepository,
        voice: Arc<VoicePresence>,
    ) -> Self {
        Self {
            db,
            channels,
            memberships,
            voice,
        }
    }

    /// JoinVoiceChannel: проверить канал и членство, войти в голос.
    ///
    /// Единый код [ErrorCode::ChannelNotFound] для «канала нет» и
    /// «нет членства»: наличие чужой комнаты не раскрывается. Тип
    /// комнаты — только `voice`; при заполненном канале текущее
    /// подключение сохраняется (атомарность в присутствии).
    pub async fn on_join_voice_channel(
        &self,
        ctx: &SocketContext,
        channel_id: u64,
    ) -> Vec<ServerMessage> {
        let channel = match self.channels.find_by_id(self.db.pool(), channel_id).await {
            Ok(Some(channel)) => channel,
            Ok(None) => return vec![error_message(ErrorCode::ChannelNotFound)],
            Err(error) => return storage_error("find voice channel", error),
        };
        match self
            .memberships
            .contains(self.db.pool(), channel.guild_id, ctx.user_id)
            .await
        {
            Ok(true) => {}
            Ok(false) => return vec![error_message(ErrorCode::ChannelNotFound)],
            Err(error) => return storage_error("voice membership check", error),
        }
        if channel.channel_type != ChannelType::Voice {
            return vec![error_message(ErrorCode::NotVoiceChannel)];
        }
        match self
            .voice
            .join(ctx, channel_id, channel.guild_id, &channel.name)
        {
            Ok(message) => vec![message],
            Err(PresenceError::VoiceChannelFull) => {
                vec![error_message(ErrorCode::VoiceChannelFull)]
            }
        }
    }

    /// LeaveVoiceChannel: покинуть текущий голос. Сервер не отвечает:
    /// клиент чистит состояние оптимистично, остальным канала уходит
    /// `voice_peer_left`.
    pub fn on_leave_voice_channel(&self, ctx: &SocketContext) {
        self.voice.leave(ctx.user_id);
    }

    /// Бинарный кадр: заголовок обязан соответствовать сессии
    /// отправителя, иначе кадр отбрасывается (подмена ID). Размер
    /// проверяет присутствие. Кто получит кадр — решает голосовое
    /// присутствие.
    pub fn on_frame(&self, ctx: &SocketContext, frame: Vec<u8>) {
        let Ok((header_user_id, _seq, _payload)) = protocol::frame::parse_header(&frame) else {
            return;
        };
        if header_user_id != ctx.user_id {
            // Кадр от чужого имени: не ретранслируем.
            return;
        }
        self.voice.relay_audio(ctx.user_id, ctx.generation, frame);
    }

    /// Команда mute: обновить состояние участника и разослать остальным.
    pub fn on_mute(&self, user_id: u64, muted: bool) {
        self.voice.set_muted(user_id, muted);
    }
}

fn error_message(code: ErrorCode) -> ServerMessage {
    ServerMessage::Error {
        code,
        request_id: None,
    }
}

fn storage_error(context: &str, error: crate::infrastructure::db::DbError) -> Vec<ServerMessage> {
    tracing::error!("{context}: {error}");
    vec![error_message(ErrorCode::Internal)]
}
