//! Обработчики авторизации: события `ready` и `error` сетевого потока
//! и решение о судьбе сессии при каждой ошибке.

use protocol::{ClientMessage, ErrorCode};

use super::session::{SessionDeps, SessionEnd};
use crate::infrastructure::session::NetSession;
use crate::infrastructure::state::Identity;

/// Успешная авторизация (`ready`): соединение установлено, личность
/// известна. Токен и адрес сервера сохраняются во внутреннее
/// состояние как пара: переподключение возможно только к адресу,
/// выдавшему токен. В снимок для UI секреты не попадают.
pub fn on_ready(
    server: &str,
    token: Option<String>,
    user_id: u64,
    username: String,
    deps: &SessionDeps,
) {
    deps.state.update(|st| {
        // Адрес обновляется только при успешной авторизации: неудачная
        // попытка подключения к другому адресу не переносит токен.
        st.server = server.to_string();
        if let Some(token) = token {
            // register/login: новая сессия, запоминаем токен.
            st.token = Some(token);
        }
        st.connected = true;
        st.connecting = false;
        st.identity = Some(Identity { user_id, username });
        st.call = None;
        st.muted = false;
        st.error = None;
        st.speaking.clear();
        st.status = "Подключено".into();
    });
}

/// Смена пароля (экран настроек, раздел «Учётная запись»): сервер
/// проверяет текущий пароль, отзывает все сессии и отвечает
/// `PasswordChanged` — сессия завершается, требуется повторный вход
/// (итог обрабатывает цикл сессии).
pub async fn change_password(session: &mut NetSession, current: &str, new: &str) {
    let _ = session
        .send_message(&ClientMessage::ChangePassword {
            current_password: current.to_string(),
            new_password: new.to_string(),
        })
        .await;
}

/// Ошибка сервера (`error`): человекочитаемый текст в состояние и
/// решение о соединении.
///
/// Семантика кодов (этап 03):
/// - `unauthenticated`, `session_expired` — токен недействителен:
///   сессия завершается, токен и личность очищаются, экран входа
///   без цикла повторов;
/// - `session_replaced` — вытеснение сокета: токен действителен,
///   соединение закрывается, но переподключение по токену возможно
///   (явное действие пользователя);
/// - остальные коды — ошибка показана, соединение живо.
pub fn on_error(code: ErrorCode, deps: &SessionDeps) -> Option<SessionEnd> {
    let text = error_text(code);
    deps.state.update(|st| st.error = Some(text.into()));
    match code {
        ErrorCode::Unauthenticated | ErrorCode::SessionExpired => Some(SessionEnd::Invalid),
        ErrorCode::SessionReplaced => Some(SessionEnd::Replaced),
        _ => None,
    }
}

/// Человекочитаемый текст кода ошибки сервера.
/// Различает недоступность сервера (текст транспорта), ошибку версии
/// протокола и неверные данные (этап 03, п. 1). Публична: текст кода
/// использует и приложение чата (ошибка отправки привязана к запросу).
pub fn error_text(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Unauthenticated => "Сессия недействительна, войдите заново",
        ErrorCode::SessionExpired => "Срок действия сессии истёк, войдите заново",
        ErrorCode::SessionReplaced => "Войти с этого аккаунта выполнено другое устройство",
        ErrorCode::TooManyRequests => "Слишком много попыток, подождите минуту",
        ErrorCode::BadPassword => "Неверный username или пароль",
        ErrorCode::UsernameTaken => "Username уже занят",
        ErrorCode::InvalidUsername => "Username: 3–32 символа без управляющих символов",
        ErrorCode::InvalidPassword => "Пароль: от 8 до 128 символов",
        ErrorCode::VoiceChannelFull => "Голосовой канал заполнен (максимум 8 участников)",
        ErrorCode::NotVoiceChannel => "Голос доступен только в голосовой комнате",
        ErrorCode::GuildNotFound => "Сервер не найден или у вас нет доступа",
        ErrorCode::NotGuildOwner => "Действие доступно только владельцу сервера",
        ErrorCode::OwnerCannotLeave => "Владелец не может покинуть свой сервер",
        ErrorCode::InviteNotFound => "Приглашение не найдено или отозвано",
        ErrorCode::InviteExpired => "Срок действия приглашения истёк",
        ErrorCode::InvalidGuildName => "Некорректное имя сервера",
        ErrorCode::InvalidChannelName => "Имя комнаты: до 64 символов без управляющих символов",
        ErrorCode::ChannelNameTaken => "На этом сервере уже есть комната с таким именем",
        ErrorCode::ChannelNotFound => "Комната не найдена или у вас нет доступа",
        ErrorCode::NotTextChannel => "Чат доступен только в текстовой комнате",
        ErrorCode::EmptyMessage => "Сообщение не может быть пустым",
        ErrorCode::MessageTooLong => "Сообщение слишком длинное (до 2000 символов)",
        ErrorCode::InvalidMessageText => "В сообщении есть недопустимые символы",
        ErrorCode::InvalidRequestId => "Некорректный идентификатор запроса",
        ErrorCode::RequestIdConflict => "Сообщение с этим идентификатором уже отправлено",
        ErrorCode::InvalidHistoryQuery => "Некорректный запрос истории",
        ErrorCode::UnsupportedVersion => "Сервер не поддерживает версию клиента, обновите клиент",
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
            // Аудиоконтроллер в этих тестах не используется (обработчики
            // ready/error к звуку не обращаются): конструктор железа не трогает.
            audio: Arc::new(crate::apps::audio::CpalAudioController::new(Arc::new(
                crate::apps::audio::backend::CpalBackend,
            ))),
            // Учётные данные в памяти: обработчики ready/error к ним
            // не обращаются (сохранение — в цикле сессии).
            credentials: Arc::new(
                crate::apps::auth::repositories::MemoryCredentialsRepository::new(),
            ),
        }
    }

    #[test]
    fn ready_stores_identity_and_token_for_reconnect() {
        let deps = deps();
        on_ready(
            "ws://server-a/ws",
            Some("token-123".into()),
            7,
            "anya".into(),
            &deps,
        );
        let snapshot = deps.state.snapshot();
        assert!(snapshot.connected);
        assert_eq!(snapshot.identity.as_ref().map(|id| id.user_id), Some(7));
        assert_eq!(snapshot.status, "Подключено");
        // Токен и адрес сохранены внутри (пара для переподключения),
        // но не в снимке.
        assert_eq!(
            deps.state.read(|st| (st.token.clone(), st.server.clone())),
            (Some("token-123".into()), "ws://server-a/ws".into())
        );
        assert!(!serde_json::to_string(&snapshot)
            .expect("serialize")
            .contains("token-123"));
    }

    #[test]
    fn ready_without_token_keeps_previous() {
        let deps = deps();
        deps.state.update(|st| {
            st.token = Some("old".into());
            st.server = "ws://old/ws".into();
        });
        on_ready("ws://old/ws", None, 7, "anya".into(), &deps);
        assert_eq!(
            deps.state.read(|st| st.token.clone()).as_deref(),
            Some("old")
        );
    }

    #[test]
    fn invalid_token_errors_end_session() {
        for code in [ErrorCode::Unauthenticated, ErrorCode::SessionExpired] {
            let deps = deps();
            assert!(matches!(on_error(code, &deps), Some(SessionEnd::Invalid)));
            assert!(deps.state.read(|st| st.error.clone()).is_some());
        }
    }

    #[test]
    fn replaced_error_ends_session_but_keeps_token_semantics() {
        let deps = deps();
        // Вытеснение: соединение завершается, но решение о чистке
        // токена принимает итог сессии (токен действителен).
        assert!(matches!(
            on_error(ErrorCode::SessionReplaced, &deps),
            Some(SessionEnd::Replaced)
        ));
    }

    #[test]
    fn other_errors_keep_session_alive() {
        let deps = deps();
        assert!(on_error(ErrorCode::VoiceChannelFull, &deps).is_none());
        assert!(on_error(ErrorCode::BadPassword, &deps).is_none());
        assert!(on_error(ErrorCode::TooManyRequests, &deps).is_none());
        assert_eq!(
            deps.state.read(|st| st.error.clone()).as_deref(),
            Some("Слишком много попыток, подождите минуту")
        );
    }
}
