//! Команды приложения чата: намерение UI превращается в сообщение
//! протокола. Подписка и история связаны: ответ `channel_subscribed`
//! содержит курсор на момент подписки, история читается после него —
//! между подпиской и чтением истории разрыва нет.

use protocol::ClientMessage;

use crate::apps::auth::session::SessionDeps;
use crate::apps::chat::models::{HistoryRequest, PendingMessage, PendingState, HISTORY_PAGE_SIZE};
use crate::infrastructure::session::NetSession;

/// Подписаться на новые сообщения комнаты.
pub async fn subscribe_channel(session: &mut NetSession, channel_id: u64) {
    let _ = session
        .send_message(&ClientMessage::SubscribeChannel { channel_id })
        .await;
}

/// Отписаться от комнаты (переключение на другую или закрытие чата).
/// Сервер идемпотентен: повторная отписка молча игнорируется.
pub async fn unsubscribe_channel(session: &mut NetSession, channel_id: u64) {
    let _ = session
        .send_message(&ClientMessage::UnsubscribeChannel { channel_id })
        .await;
}

/// Отправить сообщение или повторить отправку: `request_id` — ключ
/// идемпотентности, повтор использует тот же ключ и текст. Состояние
/// pending обновляется здесь: новая отправка создаётся, повтор
/// переводится в «отправляется». Черновик комнаты расходуется
/// отправкой и очищается.
pub async fn send_chat_message(
    session: &mut NetSession,
    deps: &SessionDeps,
    channel_id: u64,
    request_id: &str,
    text: &str,
) {
    deps.state.update(|st| {
        match st
            .chat
            .pending
            .iter_mut()
            .find(|p| p.request_id == request_id)
        {
            Some(pending) => pending.state = PendingState::Sending,
            None => st.chat.pending.push(PendingMessage {
                request_id: request_id.into(),
                channel_id,
                text: text.into(),
                state: PendingState::Sending,
            }),
        }
        st.chat.drafts.remove(&channel_id);
    });
    let _ = session
        .send_message(&ClientMessage::SendChatMessage {
            channel_id,
            request_id: request_id.into(),
            text: text.into(),
        })
        .await;
}

/// Черновик комнаты обновлён вводом пользователя: текст хранится
/// в состоянии (отдельно для каждой комнаты, в рамках аккаунта);
/// пустой черновик удаляется из карты.
pub fn update_draft(deps: &SessionDeps, channel_id: u64, text: String) {
    deps.state.update(|st| {
        if text.is_empty() {
            st.chat.drafts.remove(&channel_id);
        } else {
            st.chat.drafts.insert(channel_id, text);
        }
    });
}

/// Загрузить страницу истории по курсору (`before_id` и `after_id`
/// взаимоисключающи; без курсора — последние `limit` сообщений).
pub async fn load_channel_history(
    session: &mut NetSession,
    channel_id: u64,
    before_id: Option<u64>,
    after_id: Option<u64>,
    limit: u32,
) {
    let _ = session
        .send_message(&ClientMessage::LoadChannelHistory {
            channel_id,
            before_id,
            after_id,
            limit,
        })
        .await;
}

/// Загрузить старую страницу истории (кнопка «загрузить старше» или
/// прокрутка вверх): курсор — ID самой старой загруженной истории.
/// Если запрос уже в полёте или старше нечего загружать — игнор.
pub async fn load_older_messages(session: &mut NetSession, deps: &SessionDeps) {
    let mut out = None;
    deps.state.update(|st| {
        if st.chat.history_request.is_some() || !st.chat.has_older {
            return;
        }
        let (Some(before_id), Some(channel_id)) = (st.chat.oldest_id(), st.chat.channel_id) else {
            return;
        };
        let request = HistoryRequest::Older { before_id };
        st.chat.history_request = Some(request);
        out = Some((channel_id, before_id));
    });
    if let Some((channel_id, before_id)) = out {
        load_channel_history(
            session,
            channel_id,
            Some(before_id),
            None,
            HISTORY_PAGE_SIZE,
        )
        .await;
    }
}

/// Переподписка при смене выбора извне команды `select_channel`
/// (обновление списка комнат, удаление открытой комнаты): данные
/// прежней комнаты очищаются, старая подписка освобождается, новая
/// устанавливается.
pub async fn resubscribe_on_selection_change(
    session: &mut NetSession,
    deps: &SessionDeps,
    previous: Option<u64>,
    new_channel: Option<u64>,
) {
    deps.state.update(|st| st.chat.reset_channel(new_channel));
    if let Some(old) = previous.filter(|old| new_channel != Some(*old)) {
        unsubscribe_channel(session, old).await;
    }
    if let Some(new) = new_channel {
        subscribe_channel(session, new).await;
    }
}
