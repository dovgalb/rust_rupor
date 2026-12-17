//! Состояние чата клиента: загруженная история открытой комнаты,
//! неотправленные сообщения и черновики каналов.
//!
//! Состояние привязано к аккаунту: при выходе из системы история и
//! черновики очищаются полностью; при обрыве соединения история и
//! черновики сохраняются — повторный выбор той же комнаты позволяет
//! догрузить пропуски по курсору ID.

use std::collections::HashMap;

use protocol::ChatMessage;
use serde::Serialize;

use super::{HistoryRequest, PendingMessage, PendingState};

/// Размер страницы истории: загрузка страницами по [`HISTORY_PAGE_SIZE`]
/// (предел сервера — `protocol::HISTORY_PAGE_MAX`).
pub const HISTORY_PAGE_SIZE: u32 = 50;
/// Предел истории в памяти клиента: хранятся самые свежие сообщения.
/// Старые загружаются повторной страницей при прокрутке вверх.
pub const HISTORY_MEMORY_LIMIT: usize = 500;

/// Состояние чата открытой комнаты.
///
/// История одна (последней выбранной комнаты): переключение комнаты
/// очищает данные, черновики всех каналов сохраняются.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ChatState {
    /// Комната, к которой относится загруженная история
    /// (None — данные не загружены).
    pub channel_id: Option<u64>,
    /// Сообщения комнаты по возрастанию ID (дедуплицированы).
    pub messages: Vec<ChatMessage>,
    /// Отправляемые сообщения без подтверждения (по `request_id`).
    pub pending: Vec<PendingMessage>,
    /// Черновики каналов: ID комнаты → текст. Очистка при выходе.
    pub drafts: HashMap<u64, String>,
    /// Запрос истории в полёте (None — запросов нет).
    pub history_request: Option<HistoryRequest>,
    /// Старше самой старой загруженной истории могут быть сообщения
    /// (первая страница была полной).
    pub has_older: bool,
}

impl ChatState {
    /// ID самого свежего загруженного сообщения (None — сообщений нет).
    pub fn latest_id(&self) -> Option<u64> {
        self.messages.last().map(|m| m.id)
    }

    /// ID самого старого загруженного сообщения (None — сообщений нет).
    pub fn oldest_id(&self) -> Option<u64> {
        self.messages.first().map(|m| m.id)
    }

    /// Идёт загрузка истории (индикатор в UI).
    pub fn loading(&self) -> bool {
        self.history_request.is_some()
    }

    /// Смена комнаты: данные прежней комнаты очищаются, черновики
    /// сохраняются. Повторный выбор той же комнаты данные сохраняет.
    pub fn reset_channel(&mut self, channel_id: Option<u64>) {
        if self.channel_id != channel_id {
            self.channel_id = channel_id;
            self.messages.clear();
            self.pending.clear();
            self.history_request = None;
            self.has_older = false;
        }
    }

    /// Очистить данные комнаты (сервер покинут или комната удалена),
    /// черновики сохраняются.
    pub fn clear_channel(&mut self) {
        self.reset_channel(None);
    }

    /// Полная очистка (итог сессии: выход, недействительный токен,
    /// смена пароля): история, неотправленные сообщения и черновики.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Отправки без подтверждения помечены ошибкой (обрыв соединения
    /// во время отправки): пользователь может повторить их — ключ
    /// идемпотентности делает повтор безопасным.
    pub fn fail_sending(&mut self, error: &str) {
        for pending in &mut self.pending {
            if matches!(pending.state, PendingState::Sending) {
                pending.state = PendingState::Failed {
                    error: error.to_string(),
                };
            }
        }
    }

    /// Сессия прервана (обрыв, вытеснение): история и черновики
    /// сохраняются для восстановления, но незавершённые отправки
    /// помечаются ошибкой (доступен повтор — ключ идемпотентности
    /// делает его безопасным), а запрос истории в полёте сбрасывается
    /// (ответ не придёт; новая страница — после повторного выбора
    /// комнаты).
    pub fn on_session_interrupted(&mut self, error: &str) {
        self.fail_sending(error);
        self.history_request = None;
    }
}
