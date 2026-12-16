//! Обработчики приложения голоса: команда mute и входящие аудиокадры.
//!
//! Исходящие закодированные кадры проверяются на «в комнате и не mute»
//! перед отправкой в сеть: энкодер уже фильтрует mute, эта проверка
//! закрывает гонку «кадр застал переключение».
use protocol::frame;

use crate::apps::auth::session::SessionDeps;
use crate::infrastructure::session::NetSession;

/// Команда mute: отправить серверу, выставить флаг сессии и состояние UI.
pub async fn set_muted(session: &mut NetSession, muted: bool, deps: &SessionDeps) {
    let _ = session
        .send_message(&protocol::ClientMessage::Mute { muted })
        .await;
    deps.audio.set_muted(muted);
    deps.state.update(|st| st.muted = muted);
}

/// Бинарный кадр от сервера: подсветка «говорит» + передача миксеру.
/// Собственное эхо не воспроизводим, битый кадр молча отбрасываем.
pub fn on_binary_frame(data: &[u8], deps: &SessionDeps) {
    let Ok((user_id, _seq, payload)) = frame::parse_header(data) else {
        return;
    };
    let own_id = deps
        .state
        .read(|st| st.identity.as_ref().map(|id| id.user_id));
    if Some(user_id) == own_id {
        return;
    }
    deps.audio.peer_frame(user_id, payload.to_vec());
    let now = deps.state.now_ms();
    deps.state.update(|st| {
        st.speaking.insert(user_id, now);
    });
}

/// Отправить закодированный кадр в сеть: только в комнате и не на mute.
pub async fn send_encoded_frame(session: &mut NetSession, frame: Vec<u8>, deps: &SessionDeps) {
    if !deps.audio.is_running() || deps.audio.is_muted() {
        return;
    }
    let _ = session.send_binary(frame).await;
}
