//! Экран авторизации: сервер, имя, пароль; вход или регистрация.
//!
//! Представление рисует экран и формирует намерение пользователя
//! ([`UiCommand::Connect`]); отправку в сетевой поток выполняет
//! оболочка. Поля формы живут внутри представления: пароль остаётся
//! в UI-потоке и в разделяемое состояние не попадает.

use eframe::egui::{RichText, Ui};

use crate::infrastructure::state::{ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::{
    caption, card, column, password_field, primary_button, status_area, text_field,
};

/// Адрес сервера по умолчанию (сервер и клиент на одной машине;
/// к LAN-IP FortiClient packet filter не пропускает, loopback работает).
const DEFAULT_SERVER: &str = "ws://127.0.0.1:8080/ws";

pub struct AuthView {
    server: String,
    username: String,
    password: String,
}

impl AuthView {
    pub fn new() -> Self {
        Self {
            server: DEFAULT_SERVER.into(),
            username: String::new(),
            password: String::new(),
        }
    }

    /// Нарисовать экран и вернуть намерение пользователя, если оно
    /// сформировано (нажата кнопка входа или регистрации).
    pub fn draw(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) -> Option<UiCommand> {
        let mut intent = None;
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
                        intent = Some(self.connect(false));
                    }
                    if ui.button("Зарегистрироваться").clicked() {
                        intent = Some(self.connect(true));
                    }
                });
            });

            status_area(ui, snapshot);
        });
        intent
    }

    /// Войти или зарегистрироваться текущими значениями формы.
    fn connect(&self, register: bool) -> UiCommand {
        UiCommand::Connect {
            server: self.server.trim().into(),
            username: self.username.clone(),
            password: self.password.clone(),
            register,
        }
    }
}

impl Default for AuthView {
    fn default() -> Self {
        Self::new()
    }
}
