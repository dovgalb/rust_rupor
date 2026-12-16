//! Хендлер приложения голоса: команды mute и бинарные кадры.
//! Ответов протокол не формирует: рассылку выполняет присутствие.

use std::sync::Arc;

use crate::apps::audio::presence::VoicePresence;

pub struct AudioHandler {
    voice: Arc<VoicePresence>,
}

impl AudioHandler {
    pub fn new(voice: Arc<VoicePresence>) -> Self {
        Self { voice }
    }

    /// Бинарный кадр: переслать остальным участникам комнаты
    /// (кто получит кадр — решает голосовое присутствие).
    pub fn on_frame(&self, user_id: u64, frame: Vec<u8>) {
        self.voice.relay_audio(user_id, frame);
    }

    /// Команда mute: обновить состояние участника и разослать остальным.
    pub fn on_mute(&self, user_id: u64, muted: bool) {
        self.voice.set_muted(user_id, muted);
    }
}
