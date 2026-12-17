//! События приложения чата: сервер → состояние. Обработка детерминирована:
//! слияние истории идёт по ID, порядок поступления событий не влияет
//! на результат. Сервер рассылает `chat_message_posted` раньше
//! подтверждения автора (`chat_message_sent`), поэтому рассылка может
//! прийти до подтверждения: pending согласуется по ID подтверждённого
//! сообщения и по тексту неотправленного. События другой комнаты
//! игнорируются: чужая история не смешивается с открытой.

use protocol::{ChatMessage, ErrorCode};

use crate::apps::auth::handlers as auth_handlers;
use crate::apps::auth::session::SessionDeps;
use crate::apps::chat::models::{
    ChatState, HistoryRequest, PendingState, HISTORY_MEMORY_LIMIT, HISTORY_PAGE_SIZE,
};
use crate::apps::chat::services::{merge_messages, trim_history};
use crate::infrastructure::session::NetSession;

use super::commands;

/// Подписка на комнату оформлена: запросить историю. Если данные
/// этой комнаты сохранены (повторный выбор после обрыва) — догрузка
/// пропуска по курсору; иначе — последняя страница.
pub async fn on_channel_subscribed(session: &mut NetSession, deps: &SessionDeps, channel_id: u64) {
    let mut request = None;
    deps.state.update(|st| {
        // Подписка пришла для комнаты, которая уже не выбрана
        // (быстрое переключение): историю не запрашиваем.
        if st.chat.channel_id != Some(channel_id) {
            return;
        }
        // Запрос уже в полёте — не ломаем его.
        if st.chat.history_request.is_some() {
            return;
        }
        request = Some(history_request_for(&st.chat));
        st.chat.history_request = request;
    });
    let Some(request) = request else {
        return;
    };
    match request {
        HistoryRequest::Gap { after_id } => {
            commands::load_channel_history(
                session,
                channel_id,
                None,
                Some(after_id),
                HISTORY_PAGE_SIZE,
            )
            .await;
        }
        HistoryRequest::Latest => {
            commands::load_channel_history(session, channel_id, None, None, HISTORY_PAGE_SIZE)
                .await;
        }
        // Старая страница запрашивается только из прокрутки вверх:
        // при подписке она недостижима.
        HistoryRequest::Older { .. } => {}
    }
}

/// Вид запроса истории для открытой комнаты: данные сохранены и есть
/// загруженная история — догрузка пропуска от последнего ID; иначе —
/// последняя страница.
fn history_request_for(chat: &ChatState) -> HistoryRequest {
    match chat.latest_id() {
        Some(after_id) => HistoryRequest::Gap { after_id },
        None => HistoryRequest::Latest,
    }
}

/// Страница истории: слить в загруженную историю. Проверки:
/// комната совпадает с открытой; запрос активен; страница соответствует
/// курсору запроса (запоздавший ответ другой фазы отбрасывается).
/// Полная страница означает, что загрузка продолжается: пропуск —
/// следующая страница от последнего ID, старая страница — ещё одна
/// страница вверх.
pub async fn on_channel_history(
    session: &mut NetSession,
    deps: &SessionDeps,
    channel_id: u64,
    messages: Vec<ChatMessage>,
) {
    let mut next = None;
    deps.state.update(|st| {
        // Событие другой комнаты: игнорируем, данные не смешиваются.
        if st.chat.channel_id != Some(channel_id) {
            return;
        }
        // Ответа на активный запрос нет (выбор сменился): игнорируем.
        let Some(request) = st.chat.history_request.take() else {
            return;
        };
        // Актуальность запроса: страница должна соответствовать курсору.
        if !matches_request(&request, &messages) {
            return;
        }
        // Полнота страницы оценивается до слияния: после слияния длина
        // истории включает и ранее загруженное.
        let full_page = messages.len() as u32 >= HISTORY_PAGE_SIZE;
        merge_messages(&mut st.chat.messages, messages);
        trim_history(&mut st.chat.messages, HISTORY_MEMORY_LIMIT);
        // Подтверждённое сообщение могло попасть в историю страницей:
        // pending больше не нужен.
        drop_reconciled_pending(&mut st.chat);
        match request {
            HistoryRequest::Latest | HistoryRequest::Older { .. } => {
                st.chat.has_older = full_page;
            }
            HistoryRequest::Gap { .. } => {
                // Пропуск мог быть длиннее страницы: продолжаем от
                // последнего ID загруженной истории.
                if full_page {
                    if let Some(after_id) = st.chat.latest_id() {
                        st.chat.history_request = Some(HistoryRequest::Gap { after_id });
                        next = Some(after_id);
                    }
                }
            }
        }
    });
    if let Some(after_id) = next {
        commands::load_channel_history(
            session,
            channel_id,
            None,
            Some(after_id),
            HISTORY_PAGE_SIZE,
        )
        .await;
    }
}

/// Актуальность страницы запросу: Gap — все сообщения новее курсора,
/// Older — все старше курсора (сервер гарантирует диапазон; проверка
/// отбрасывает запоздавший ответ другой фазы загрузки).
fn matches_request(request: &HistoryRequest, messages: &[ChatMessage]) -> bool {
    match request {
        HistoryRequest::Latest => true,
        HistoryRequest::Gap { after_id } => messages.iter().all(|m| m.id > *after_id),
        HistoryRequest::Older { before_id } => messages.iter().all(|m| m.id < *before_id),
    }
}

/// Подтверждённые (но ещё не попавшие в загруженную историю) сообщения
/// удаляются из pending, когда их ID появляется в истории.
fn drop_reconciled_pending(chat: &mut ChatState) {
    chat.pending.retain(|pending| match &pending.state {
        PendingState::Sent { message } => !chat.messages.iter().any(|m| m.id == message.id),
        _ => true,
    });
}

/// Подтверждение отправки (`chat_message_sent`): каноническое
/// сообщение с ID и автором. Если сообщение уже в загруженной
/// истории — pending удаляется, иначе помечается подтверждённым.
/// Подтверждение для чужой или истёкшей отправки игнорируется.
pub fn on_chat_message_sent(deps: &SessionDeps, request_id: &str, message: ChatMessage) {
    deps.state.update(|st| {
        let Some(index) = st
            .chat
            .pending
            .iter()
            .position(|p| p.request_id == request_id)
        else {
            return;
        };
        if st.chat.messages.iter().any(|m| m.id == message.id) {
            st.chat.pending.remove(index);
        } else {
            st.chat.pending[index].state = PendingState::Sent { message };
        }
    });
}

/// Новое сообщение в комнате (рассылка после сохранения): вставить
/// в историю и согласовать pending. Сервер шлёт рассылку раньше
/// подтверждения автора, поэтому сообщение может прийти до ack:
/// неотправленная pending с тем же текстом в той же комнате — это оно
/// (ID у неотправленных ещё нет, сравнение по тексту); подтверждённая
/// удаляется по ID.
pub fn on_chat_message_posted(deps: &SessionDeps, message: ChatMessage) {
    deps.state.update(|st| {
        if st.chat.channel_id != Some(message.channel_id) {
            return;
        }
        let posted_id = message.id;
        let posted_channel = message.channel_id;
        let posted_text = message.text.clone();
        merge_messages(&mut st.chat.messages, vec![message]);
        trim_history(&mut st.chat.messages, HISTORY_MEMORY_LIMIT);
        st.chat.pending.retain(|pending| match &pending.state {
            PendingState::Sent { message } => message.id != posted_id,
            // Неотправленное с тем же текстом в той же комнате — это
            // сообщение: рассылка пришла до подтверждения.
            PendingState::Sending => {
                !(pending.channel_id == posted_channel && pending.text == posted_text)
            }
            // Ошибка отправки видна пользователю: не удаляем.
            PendingState::Failed { .. } => true,
        });
    });
}

/// Ошибка, привязанная к запросу чата (`request_id`): отправить
/// сообщение помеченным неудачей. Пользователь может повторить
/// отправку — тот же `request_id` и текст (идемпотентность сервера).
/// Глобальная ошибка не выставляется: ошибка привязана к сообщению
/// в переписке.
pub fn on_chat_error(deps: &SessionDeps, code: ErrorCode, request_id: &str) {
    let text = auth_handlers::error_text(code);
    deps.state.update(|st| {
        let Some(pending) = st
            .chat
            .pending
            .iter_mut()
            .find(|p| p.request_id == request_id)
        else {
            return; // отправка истекла (смена комнаты): ошибку не показываем
        };
        pending.state = PendingState::Failed {
            error: text.to_string(),
        };
    });
}
