//! UI клиента: экраны авторизации, лобби и комнаты (eframe + egui).
//!
//! Один бинарник, одинаковые экраны на Windows и macOS. UI читает
//! [NetState] из разделяемого состояния и отправляет [UiCommand]
//! в сетевой поток; перерисовка запрашивается сетевым потоком.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui;
use eframe::egui::{Color32, RichText};

use crate::audio::streams::SPEAKING_WINDOW_MS;
use crate::net::NetHandle;
use crate::state::{NetState, Screen, UiCommand};

/// Адрес сервера по умолчанию (сервер и клиент на одной машине;
/// к LAN-IP FortiClient packet filter не пропускает, loopback работает).
const DEFAULT_SERVER: &str = "ws://127.0.0.1:8080/ws";

pub struct RuporApp {
    net: NetHandle,
    state: Arc<Mutex<NetState>>,
    // Поля форм.
    server: String,
    username: String,
    password: String,
    room_name: String,
    room_code: String,
}

impl RuporApp {
    pub fn new(net: NetHandle, state: Arc<Mutex<NetState>>) -> Self {
        Self {
            net,
            state,
            server: DEFAULT_SERVER.into(),
            username: String::new(),
            password: String::new(),
            room_name: String::new(),
            room_code: String::new(),
        }
    }

    /// Снимок состояния для отрисовки кадра.
    fn snapshot(&self) -> NetState {
        self.state.lock().expect("net state lock").clone()
    }

    fn send(&self, cmd: UiCommand) {
        self.net.send(cmd);
    }
}

impl eframe::App for RuporApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let state = self.snapshot();
        match state.screen() {
            Screen::Auth => self.screen_auth(ui, &state),
            Screen::Lobby => self.screen_lobby(ui, &state),
            Screen::Room => self.screen_room(ui, &state),
        }
    }
}

impl RuporApp {
    /// Экран авторизации: сервер, имя, пароль; вход или регистрация.
    fn screen_auth(&mut self, ui: &mut egui::Ui, state: &NetState) {
        ui.horizontal(|ui| {
            ui.heading("Rast Rupor — голосовые комнаты");
        });
        ui.add_space(12.0);

        ui.label("Сервер");
        ui.text_edit_singleline(&mut self.server);
        ui.add_space(4.0);

        ui.label("Имя пользователя");
        ui.text_edit_singleline(&mut self.username);
        ui.add_space(4.0);

        ui.label("Пароль");
        ui.add(egui::TextEdit::singleline(&mut self.password).password(true));
        ui.add_space(12.0);

        if ui.button("Войти").clicked() {
            self.send(UiCommand::Connect {
                server: self.server.trim().into(),
                username: self.username.clone(),
                password: self.password.clone(),
                register: false,
            });
        }
        if ui.button("Зарегистрироваться").clicked() {
            self.send(UiCommand::Connect {
                server: self.server.trim().into(),
                username: self.username.clone(),
                password: self.password.clone(),
                register: true,
            });
        }

        if let Some(error) = &state.error {
            ui.add_space(8.0);
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if !state.status.is_empty() {
            ui.add_space(8.0);
            ui.label(&state.status);
        }
    }

    /// Лобби: создание/вход в комнату, переподключение, выход.
    fn screen_lobby(&mut self, ui: &mut egui::Ui, state: &NetState) {
        let username = state
            .identity
            .as_ref()
            .map(|id| id.username.as_str())
            .unwrap_or("?");
        ui.heading(format!("Вы вошли как {username}"));
        ui.add_space(8.0);

        if !state.connected {
            ui.colored_label(Color32::GOLD, "Нет соединения с сервером");
            if let Some(token) = &state.token {
                if ui.button("Переподключиться").clicked() {
                    self.send(UiCommand::Reconnect {
                        server: self.server.trim().into(),
                        token: token.clone(),
                    });
                }
            }
            ui.add_space(8.0);
        }

        ui.separator();
        ui.add_space(4.0);

        ui.label("Создать комнату");
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.room_name);
            if ui.button("Создать").clicked() && state.connected {
                self.send(UiCommand::CreateRoom {
                    name: self.room_name.clone(),
                });
            }
        });
        ui.add_space(4.0);

        ui.label("Войти в комнату по коду");
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.room_code);
            if ui.button("Войти").clicked() && state.connected {
                self.send(UiCommand::JoinRoom {
                    code: self.room_code.clone(),
                });
            }
        });

        if let Some(error) = &state.error {
            ui.add_space(8.0);
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if !state.status.is_empty() {
            ui.add_space(8.0);
            ui.label(&state.status);
        }

        ui.add_space(12.0);
        ui.separator();
        if ui.button("Выйти из системы").clicked() {
            self.send(UiCommand::Logout);
        }
    }

    /// Комната: участники, mute, выход.
    fn screen_room(&mut self, ui: &mut egui::Ui, state: &NetState) {
        let Some(room) = &state.room else {
            return; // теоретически недостижимо: screen() фильтрует
        };
        let now = Instant::now();

        ui.heading(format!("Комната «{}» — код {}", room.name, room.code));
        ui.add_space(8.0);

        ui.strong(format!("Участники ({})", room.members.len()));
        ui.add_space(4.0);
        for member in &room.members {
            let speaking = state
                .speaking
                .get(&member.user_id)
                .is_some_and(|t| now.duration_since(*t).as_millis() < SPEAKING_WINDOW_MS);
            let mut text = RichText::new(&member.username);
            if speaking {
                text = text.color(Color32::LIGHT_GREEN);
            }
            if member.muted {
                text = text.strong();
                ui.label(text);
                ui.label("— микрофон выключен");
            } else {
                ui.label(text);
            }
        }

        ui.add_space(12.0);
        let mute_label = if state.muted {
            "Включить микрофон"
        } else {
            "Выключить микрофон"
        };
        if ui.button(mute_label).clicked() {
            self.send(UiCommand::SetMuted(!state.muted));
        }
        if ui.button("Покинуть комнату").clicked() {
            self.send(UiCommand::LeaveRoom);
        }

        if let Some(error) = &state.error {
            ui.add_space(8.0);
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if !state.status.is_empty() {
            ui.add_space(8.0);
            ui.label(&state.status);
        }
    }
}
