//! Модели приложения голоса: ошибки голосового присутствия.

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PresenceError {
    #[error("voice channel has reached the member limit")]
    VoiceChannelFull,
}
