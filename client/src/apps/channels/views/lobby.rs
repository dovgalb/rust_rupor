//! Лобби: панель серверов-сообществ (этап 04) и отдельный раздел
//! старых комнат по коду (вход в голос сохраняется до этапа 08),
//! переподключение, выход.

use eframe::egui::{RichText, Ui};

use crate::apps::guilds::views::GuildsPanel;
use crate::infrastructure::state::{ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::{
    caption, card, column, full_width_primary_button, status_area, text_field,
};

pub struct LobbyView {
    guilds: GuildsPanel,
    room_name: String,
    room_code: String,
}

impl LobbyView {
    pub fn new() -> Self {
        Self {
            guilds: GuildsPanel::new(),
            room_name: String::new(),
            room_code: String::new(),
        }
    }

    /// Нарисовать экран и вернуть намерение пользователя, если оно
    /// сформировано. Кнопки комнат активны только при соединении.
    pub fn draw(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) -> Option<UiCommand> {
        let mut intent = None;
        let username = snapshot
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

            if !snapshot.connected {
                ui.colored_label(theme::WARN, "Нет соединения с сервером");
                // Токен для переподключения хранит сетевой поток;
                // UI знает только флаг доступности.
                if snapshot.can_reconnect && ui.button("Переподключиться").clicked()
                {
                    intent = Some(UiCommand::Reconnect);
                }
                ui.add_space(12.0);
            }

            // Серверы-сообщества: членство независимо от подключения
            // и голоса.
            if let Some(cmd) = self.guilds.draw(ui, snapshot) {
                intent = Some(cmd);
            }
            ui.add_space(12.0);

            // Отдельный раздел: старые комнаты по коду (вход в голос
            // сохраняется до этапа 08).
            card(ui, |ui| {
                caption(ui, "КОМНАТЫ ПО КОДУ (ВХОД В ГОЛОС, ДО ЭТАПА 08)");
                text_field(ui, &mut self.room_name, "название комнаты");
                ui.add_space(10.0);
                if full_width_primary_button(ui, "Создать комнату").clicked() && snapshot.connected
                {
                    intent = Some(UiCommand::CreateRoom {
                        name: self.room_name.clone(),
                    });
                }
                ui.add_space(12.0);
                text_field(ui, &mut self.room_code, "код из 6 символов");
                ui.add_space(10.0);
                if full_width_primary_button(ui, "Войти в комнату").clicked() && snapshot.connected
                {
                    intent = Some(UiCommand::JoinRoom {
                        code: self.room_code.clone(),
                    });
                }
            });

            status_area(ui, snapshot);

            ui.add_space(20.0);
            if ui
                .button(RichText::new("Выйти из системы").color(theme::TEXT_WEAK))
                .clicked()
            {
                intent = Some(UiCommand::Logout);
            }
        });
        intent
    }
}

impl Default for LobbyView {
    fn default() -> Self {
        Self::new()
    }
}
