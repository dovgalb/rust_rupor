//! Обработчики авторизации: события `ready` и `error` сетевого потока.

use protocol::ErrorCode;

use super::session::SessionDeps;
use crate::infrastructure::state::Identity;

/// Успешная авторизация (`ready`): соединение установлено, личность
/// известна. Токен сохраняется во внутреннем состоянии для
/// переподключения; в снимок для UI он не попадает.
pub fn on_ready(token: Option<String>, user_id: u64, username: String, deps: &SessionDeps) {
    deps.state.update(|st| {
        if let Some(token) = token {
            // register/login: новая сессия, запоминаем токен.
            st.token = Some(token);
        }
        st.connected = true;
        st.identity = Some(Identity { user_id, username });
        st.room = None;
        st.muted = false;
        st.error = None;
        st.speaking.clear();
        st.status = "Подключено".into();
    });
}

/// Ошибка сервера (`error`): человекочитаемый текст в состояние.
/// Возвращает «соединение завершено»: невалидная сессия
/// (`unauthenticated`) означает, что сервер закрывает сокет.
pub fn on_error(code: ErrorCode, deps: &SessionDeps) -> bool {
    let text = error_text(code);
    deps.state.update(|st| st.error = Some(text.into()));
    code == ErrorCode::Unauthenticated
}

/// Человекочитаемый текст кода ошибки сервера.
fn error_text(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Unauthenticated => "Сессия недействительна, войдите заново",
        ErrorCode::BadPassword => "Неверный username или пароль",
        ErrorCode::UsernameTaken => "Username уже занят",
        ErrorCode::InvalidUsername => "Username: 3–32 символа без управляющих символов",
        ErrorCode::InvalidPassword => "Пароль: минимум 8 символов",
        ErrorCode::RoomNotFound => "Комната с таким кодом не найдена",
        ErrorCode::RoomFull => "Комната заполнена (максимум 8 участников)",
        ErrorCode::InvalidRoomName => "Некорректное имя комнаты",
        ErrorCode::UnsupportedVersion => "Версия протокола не поддерживается сервером",
        ErrorCode::InvalidMessage => "Сервер отклонил сообщение",
        ErrorCode::Internal => "Внутренняя ошибка сервера",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::clock::{Clock, SystemClock};
    use crate::infrastructure::state::{AppState, RepaintHook, StateStore};
    use std::sync::Arc;

    fn deps() -> SessionDeps {
        let repaint: RepaintHook = Arc::new(|| {});
        SessionDeps {
            state: Arc::new(StateStore::new(
                AppState::default(),
                Arc::new(SystemClock) as Arc<dyn Clock>,
                repaint,
            )),
            transport: crate::infrastructure::transport::ws_transport_factory(),
            audio: Arc::new(crate::apps::audio::CpalAudioController::new()),
        }
    }

    #[test]
    fn ready_stores_identity_and_token_for_reconnect() {
        let deps = deps();
        on_ready(Some("token-123".into()), 7, "anya".into(), &deps);
        let snapshot = deps.state.snapshot();
        assert!(snapshot.connected);
        assert_eq!(snapshot.identity.as_ref().map(|id| id.user_id), Some(7));
        assert_eq!(snapshot.status, "Подключено");
        // Токен сохранён внутри (для переподключения), но не в снимке.
        assert_eq!(
            deps.state.read(|st| st.token.clone()).as_deref(),
            Some("token-123")
        );
        assert!(!serde_json::to_string(&snapshot)
            .expect("serialize")
            .contains("token-123"));
    }

    #[test]
    fn ready_without_token_keeps_previous() {
        let deps = deps();
        deps.state.update(|st| st.token = Some("old".into()));
        on_ready(None, 7, "anya".into(), &deps);
        assert_eq!(
            deps.state.read(|st| st.token.clone()).as_deref(),
            Some("old")
        );
    }

    #[test]
    fn unauthenticated_error_ends_session() {
        let deps = deps();
        assert!(on_error(ErrorCode::Unauthenticated, &deps));
        assert_eq!(
            deps.state.read(|st| st.error.clone()).as_deref(),
            Some("Сессия недействительна, войдите заново")
        );
    }

    #[test]
    fn other_errors_keep_session_alive() {
        let deps = deps();
        assert!(!on_error(ErrorCode::RoomFull, &deps));
        assert!(!on_error(ErrorCode::BadPassword, &deps));
        assert_eq!(
            deps.state.read(|st| st.error.clone()).as_deref(),
            Some("Неверный username или пароль")
        );
    }
}
