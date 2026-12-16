//! UI клиента: экраны авторизации, лобби и комнаты (eframe + egui).
//!
//! Один бинарник, одинаковые экраны на Windows и macOS. UI читает
//! [NetState] из разделяемого состояния и отправляет [UiCommand]
//! в сетевой поток; перерисовка запрашивается сетевым потоком.
//!
//! Раскладка: центрированная колонка фиксированной ширины на каждом
//! экране; цвета и отступы берутся из [crate::theme].

use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui;
use eframe::egui::{CornerRadius, Margin, RichText};

use crate::audio::streams::SPEAKING_WINDOW_MS;
use crate::net::NetHandle;
use crate::state::{NetState, Screen, UiCommand};
use crate::theme;

/// Адрес сервера по умолчанию (сервер и клиент на одной машине;
/// к LAN-IP FortiClient packet filter не пропускает, loopback работает).
const DEFAULT_SERVER: &str = "ws://127.0.0.1:8080/ws";

/// Ширина центральной колонки, общая для всех экранов.
const COLUMN_WIDTH: f32 = 420.0;
/// Внутренний отступ карточек-секций.
const CARD_PADDING: i8 = 18;
/// Минимальная ширина кнопок действий («Войти», «Покинуть комнату»).
const ACTION_BUTTON_WIDTH: f32 = 150.0;
/// Размер области индикатора «говорит».
const SPEAKING_DOT_SIZE: f32 = 14.0;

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

    /// Войти или зарегистрироваться текущими значениями формы.
    fn connect(&self, register: bool) {
        self.send(UiCommand::Connect {
            server: self.server.trim().into(),
            username: self.username.clone(),
            password: self.password.clone(),
            register,
        });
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
        column(ui, |ui| {
            ui.add_space(48.0);
            ui.label(RichText::new("Rast Rupor").size(30.0).strong());
            ui.add_space(2.0);
            ui.label(RichText::new("голосовые комнаты").color(theme::TEXT_WEAK));
            ui.add_space(32.0);

            card(ui, |ui| {
                caption(ui, "СЕРВЕР");
                text_field(ui, &mut self.server, "ws://host:port");
                ui.add_space(12.0);

                caption(ui, "ИМЯ ПОЛЬЗОВАТЕЛЯ");
                text_field(ui, &mut self.username, "3–32 символа");
                ui.add_space(12.0);

                caption(ui, "ПАРОЛЬ");
                password_field(ui, &mut self.password, "минимум 8 символов");
                ui.add_space(16.0);

                ui.horizontal(|ui| {
                    if primary_button(ui, "Войти").clicked() {
                        self.connect(false);
                    }
                    if ui.button("Зарегистрироваться").clicked() {
                        self.connect(true);
                    }
                });
            });

            status_area(ui, state);
        });
    }

    /// Лобби: создание/вход в комнату, переподключение, выход.
    fn screen_lobby(&mut self, ui: &mut egui::Ui, state: &NetState) {
        let username = state
            .identity
            .as_ref()
            .map(|id| id.username.as_str())
            .unwrap_or("?");

        column(ui, |ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("вы вошли как")
                    .small()
                    .color(theme::TEXT_WEAK),
            );
            ui.label(RichText::new(username).size(22.0).strong());
            ui.add_space(20.0);

            if !state.connected {
                ui.colored_label(theme::WARN, "Нет соединения с сервером");
                if let Some(token) = &state.token {
                    if ui.button("Переподключиться").clicked() {
                        self.send(UiCommand::Reconnect {
                            server: self.server.trim().into(),
                            token: token.clone(),
                        });
                    }
                }
                ui.add_space(12.0);
            }

            card(ui, |ui| {
                caption(ui, "СОЗДАТЬ КОМНАТУ");
                text_field(ui, &mut self.room_name, "название комнаты");
                ui.add_space(10.0);
                if full_width_primary_button(ui, "Создать").clicked() && state.connected {
                    self.send(UiCommand::CreateRoom {
                        name: self.room_name.clone(),
                    });
                }
            });
            ui.add_space(12.0);

            card(ui, |ui| {
                caption(ui, "ВОЙТИ В КОМНАТУ ПО КОДУ");
                text_field(ui, &mut self.room_code, "код из 6 символов");
                ui.add_space(10.0);
                if full_width_primary_button(ui, "Войти").clicked() && state.connected {
                    self.send(UiCommand::JoinRoom {
                        code: self.room_code.clone(),
                    });
                }
            });

            status_area(ui, state);

            ui.add_space(20.0);
            if ui
                .button(RichText::new("Выйти из системы").color(theme::TEXT_WEAK))
                .clicked()
            {
                self.send(UiCommand::Logout);
            }
        });
    }

    /// Комната: участники, mute, выход.
    fn screen_room(&mut self, ui: &mut egui::Ui, state: &NetState) {
        let Some(room) = &state.room else {
            return; // теоретически недостижимо: screen() фильтрует
        };
        let now = Instant::now();

        column(ui, |ui| {
            ui.add_space(12.0);
            ui.label(RichText::new(&room.name).size(22.0).strong());
            ui.horizontal(|ui| {
                ui.label(RichText::new("код комнаты").small().color(theme::TEXT_WEAK));
                code_chip(ui, &room.code);
            });
            ui.add_space(16.0);

            card(ui, |ui| {
                caption(ui, &format!("УЧАСТНИКИ — {}", room.members.len()));
                ui.add_space(4.0);
                for member in &room.members {
                    let speaking = state
                        .speaking
                        .get(&member.user_id)
                        .is_some_and(|t| now.duration_since(*t).as_millis() < SPEAKING_WINDOW_MS);
                    let is_self = state
                        .identity
                        .as_ref()
                        .is_some_and(|id| id.user_id == member.user_id);
                    ui.horizontal(|ui| {
                        speaking_dot(ui, speaking);
                        let mut text = RichText::new(&member.username);
                        if speaking {
                            text = text.color(theme::SPEAKING).strong();
                        }
                        ui.label(text);
                        let mut note = String::new();
                        if is_self {
                            note.push_str("(вы)");
                        }
                        if member.muted {
                            if !note.is_empty() {
                                note.push(' ');
                            }
                            note.push_str("микрофон выключен");
                        }
                        if !note.is_empty() {
                            ui.label(RichText::new(note).small().color(theme::TEXT_WEAK));
                        }
                    });
                }
            });

            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if state.muted {
                    if primary_button(ui, "Включить микрофон").clicked() {
                        self.send(UiCommand::SetMuted(false));
                    }
                } else if ui.button("Выключить микрофон").clicked() {
                    self.send(UiCommand::SetMuted(true));
                }
                if danger_button(ui, "Покинуть комнату").clicked() {
                    self.send(UiCommand::LeaveRoom);
                }
            });

            status_area(ui, state);
        });
    }
}

/// Центрированная колонка фиксированной ширины: отступы по бокам
/// вычисляются от текущей ширины окна.
fn column<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let side_space = ((ui.available_width() - COLUMN_WIDTH) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        ui.add_space(side_space);
        ui.vertical_centered_justified(|ui| {
            ui.set_width(COLUMN_WIDTH);
            add_contents(ui)
        })
        .inner
    })
    .inner
}

/// Карточка-секция: фон, скругления и внутренний отступ.
fn card<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::CARD)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(CARD_PADDING))
        .show(ui, add_contents)
        .inner
}

/// Мелкая подпись над полем ввода или секцией.
fn caption(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).small().color(theme::TEXT_WEAK));
}

/// Поле ввода на всю ширину колонки.
fn text_field(ui: &mut egui::Ui, buf: &mut String, hint: &str) {
    ui.add(
        egui::TextEdit::singleline(buf)
            .hint_text(hint)
            .desired_width(ui.available_width()),
    );
}

/// Поле ввода пароля на всю ширину колонки.
fn password_field(ui: &mut egui::Ui, buf: &mut String, hint: &str) {
    ui.add(
        egui::TextEdit::singleline(buf)
            .hint_text(hint)
            .password(true)
            .desired_width(ui.available_width()),
    );
}

/// Главная кнопка с акцентным фоном.
fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(text)
            .fill(theme::ACCENT)
            .min_size(egui::vec2(ACTION_BUTTON_WIDTH, 0.0))
            .corner_radius(CornerRadius::same(8)),
    )
}

/// Главная кнопка на всю ширину колонки.
fn full_width_primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let width = ui.available_width();
    ui.add(
        egui::Button::new(text)
            .fill(theme::ACCENT)
            .min_size(egui::vec2(width, 0.0))
            .corner_radius(CornerRadius::same(8)),
    )
}

/// Кнопка разрушающего действия.
fn danger_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(text)
            .fill(theme::DANGER)
            .min_size(egui::vec2(ACTION_BUTTON_WIDTH, 0.0))
            .corner_radius(CornerRadius::same(8)),
    )
}

/// Код комнаты: моноширинный шрифт на фоне карточки.
fn code_chip(ui: &mut egui::Ui, code: &str) {
    egui::Frame::new()
        .fill(theme::CARD)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(code).monospace().strong());
        });
}

/// Точка-индикатор рядом с именем: зелёная, когда участник говорит.
fn speaking_dot(ui: &mut egui::Ui, speaking: bool) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(SPEAKING_DOT_SIZE, SPEAKING_DOT_SIZE),
        egui::Sense::hover(),
    );
    let (color, radius) = if speaking {
        (theme::SPEAKING, SPEAKING_DOT_SIZE / 3.5)
    } else {
        (theme::IDLE_DOT, SPEAKING_DOT_SIZE / 4.5)
    };
    ui.painter().circle_filled(rect.center(), radius, color);
}

/// Ошибка и статусная строка внизу экрана.
fn status_area(ui: &mut egui::Ui, state: &NetState) {
    if let Some(error) = &state.error {
        ui.add_space(14.0);
        ui.colored_label(theme::ERROR, error.as_str());
    }
    if !state.status.is_empty() {
        ui.add_space(8.0);
        ui.weak(&state.status);
    }
}
