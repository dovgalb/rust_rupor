//! Состояние клиента, разделяемое между UI-потоком и сетевым потоком.

use std::collections::HashMap;
use std::time::Instant;

/// Команда из UI в сетевой поток.
pub enum UiCommand {
    /// Подключиться и аутентифицироваться паролем.
    Connect {
        server: String,
        username: String,
        password: String,
        register: bool,
    },
    /// Переподключиться по токену сессии.
    Reconnect {
        server: String,
        token: String,
    },
    /// Переключить mute (клиент перестаёт передавать).
    SetMuted(bool),
    CreateRoom {
        name: String,
    },
    JoinRoom {
        code: String,
    },
    LeaveRoom,
    Logout,
}

/// Кто вошёл.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub user_id: u64,
    pub username: String,
}

/// Участник в списке комнаты.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberView {
    pub user_id: u64,
    pub username: String,
    pub muted: bool,
}

/// Текущая комната.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomView {
    pub code: String,
    pub name: String,
    pub members: Vec<MemberView>,
}

/// Разделяемое состояние. UI читает его каждый кадр, сетевой поток
/// обновляет при событиях и просит перерисовку.
#[derive(Debug, Clone, Default)]
pub struct NetState {
    /// Соединение установлено и аутентифицировано.
    pub connected: bool,
    pub identity: Option<Identity>,
    /// Токен текущей сессии (для переподключения после обрыва).
    pub token: Option<String>,
    pub room: Option<RoomView>,
    pub muted: bool,
    /// Статусная строка для пользователя.
    pub status: String,
    /// Последняя ошибка сервера (человекочитаемо).
    pub error: Option<String>,
    /// Кто из участников говорил недавно (для подсветки «кто говорит»).
    pub speaking: HashMap<u64, Instant>,
}

impl NetState {
    /// Экран, который должен показать UI.
    pub fn screen(&self) -> Screen {
        match (&self.identity, &self.room) {
            (None, _) => Screen::Auth,
            (Some(_), None) => Screen::Lobby,
            (Some(_), Some(_)) => Screen::Room,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Auth,
    Lobby,
    Room,
}
