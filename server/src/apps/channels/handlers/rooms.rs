//! Хендлер старых комнат: команды create/join/leave превращаются
//! в данные комнат (приложение channels) и голосовое присутствие
//! (приложение audio).

use std::sync::Arc;

use protocol::{ErrorCode, ServerMessage};

use crate::apps::audio::models::PresenceError;
use crate::apps::audio::presence::VoicePresence;
use crate::apps::channels::models::{RoomRecord, RoomsError};
use crate::apps::channels::services::RoomsService;
use crate::infrastructure::connections::SocketContext;

pub struct RoomsHandler {
    rooms: RoomsService,
    voice: Arc<VoicePresence>,
}

impl RoomsHandler {
    pub fn new(rooms: RoomsService, voice: Arc<VoicePresence>) -> Self {
        Self { rooms, voice }
    }

    /// CreateRoom: создать запись комнаты и войти в голос.
    /// Создатель сразу становится участником.
    pub async fn on_create_room(&self, ctx: &SocketContext, name: &str) -> Vec<ServerMessage> {
        let record = match self.rooms.create(ctx.user_id, name).await {
            Ok(record) => record,
            Err(error) => return vec![error_message(map_rooms_error("create room", error))],
        };
        match self.join_voice(ctx, &record) {
            Ok(message) => vec![message],
            Err(code) => vec![error_message(code)],
        }
    }

    /// JoinRoom: найти комнату по коду (регистронезависимо) и войти в голос.
    pub async fn on_join_room(&self, ctx: &SocketContext, code: &str) -> Vec<ServerMessage> {
        // Код регистронезависим: нормализуем до поиска.
        let code = code.trim().to_ascii_uppercase();
        let record = match self.rooms.find_by_code(&code).await {
            Ok(Some(record)) => record,
            Ok(None) => return vec![error_message(ErrorCode::RoomNotFound)],
            Err(error) => return vec![error_message(map_rooms_error("find room", error))],
        };
        match self.join_voice(ctx, &record) {
            Ok(message) => vec![message],
            Err(code) => vec![error_message(code)],
        }
    }

    /// LeaveRoom: покинуть текущую комнату; остальным уходит peer_left.
    pub fn on_leave_room(&self, ctx: &SocketContext) -> Vec<ServerMessage> {
        self.voice.leave(ctx.user_id);
        vec![]
    }

    /// Войти в голосовое присутствие и получить состояние комнаты
    /// для вошедшего.
    fn join_voice(
        &self,
        ctx: &SocketContext,
        record: &RoomRecord,
    ) -> Result<ServerMessage, ErrorCode> {
        match self.voice.join(
            ctx.user_id,
            &ctx.username,
            record.id,
            &record.code,
            &record.name,
            ctx.out_tx.clone(),
        ) {
            Ok(message) => Ok(message),
            Err(PresenceError::RoomFull) => Err(ErrorCode::RoomFull),
        }
    }
}

fn error_message(code: ErrorCode) -> ServerMessage {
    ServerMessage::Error {
        code,
        request_id: None,
    }
}

/// Сопоставить ошибку приложения с кодом протокола.
fn map_rooms_error(context: &str, error: RoomsError) -> ErrorCode {
    match error {
        RoomsError::InvalidRoomName => ErrorCode::InvalidRoomName,
        RoomsError::Storage(inner) => {
            tracing::error!("{context}: {inner}");
            ErrorCode::Internal
        }
    }
}
