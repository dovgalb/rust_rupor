//! Панель серверов-сообществ в лобби: список своих серверов, формы
//! создания и вступления по приглашению, панель выбранного сообщества
//! (участники, действия владельца, выход участника).
//!
//! Панель только формирует намерения ([`UiCommand`]); состояние
//! обновляет сетевой поток. Адрес подключения к серверу — понятие
//! экрана авторизации; здесь «сервер» — сообщество (название).

use eframe::egui::{RichText, Ui};

use crate::infrastructure::state::{ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::{
    caption, card, code_chip, danger_button, full_width_primary_button, text_field,
};

pub struct GuildsPanel {
    /// Название нового сервера (форма создания).
    create_name: String,
    /// Код приглашения (форма вступления).
    join_code: String,
    /// Новое название выбранного сервера (переименование владельцем).
    rename_name: String,
}

impl GuildsPanel {
    pub fn new() -> Self {
        Self {
            create_name: String::new(),
            join_code: String::new(),
            rename_name: String::new(),
        }
    }

    /// Нарисовать панель и вернуть намерение пользователя, если оно
    /// сформировано. Действия сервера активны только при соединении.
    pub fn draw(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) -> Option<UiCommand> {
        let mut intent = None;

        self.draw_guild_list(ui, snapshot, &mut intent);
        self.draw_selected_guild(ui, snapshot, &mut intent);
        self.draw_forms(ui, snapshot, &mut intent);

        intent
    }

    /// Список своих серверов: пустое состояние или selectable-строки.
    /// Повторный клик по выбранному серверу снимает выбор.
    fn draw_guild_list(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        card(ui, |ui| {
            caption(ui, "МОИ СЕРВЕРЫ");
            if snapshot.guilds.is_empty() {
                ui.label(
                    RichText::new("Вы пока не состоитете ни в одном сервере")
                        .small()
                        .color(theme::TEXT_WEAK),
                );
            } else {
                let my_id = snapshot.identity.as_ref().map(|id| id.user_id);
                for guild in &snapshot.guilds {
                    let selected = snapshot.selected_guild == Some(guild.id);
                    let is_owner = my_id == Some(guild.owner_id);
                    let name = if is_owner {
                        format!("{} (владелец)", guild.name)
                    } else {
                        guild.name.clone()
                    };
                    if ui.selectable_label(selected, name).clicked() {
                        *intent = Some(UiCommand::SelectGuild {
                            guild_id: if selected { None } else { Some(guild.id) },
                        });
                    }
                }
            }
        });
    }

    /// Панель выбранного сервера: участники и действия. Владелец
    /// видит переименование и приглашения; покинуть свой сервер
    /// нельзя — объяснение показано прямо в панели.
    fn draw_selected_guild(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        let Some(guild_id) = snapshot.selected_guild else {
            return;
        };
        let Some(guild) = snapshot.guilds.iter().find(|g| g.id == guild_id) else {
            return;
        };

        card(ui, |ui| {
            caption(ui, "СООБЩЕСТВО");
            ui.label(RichText::new(&guild.name).size(18.0).strong());
            ui.add_space(8.0);

            caption(ui, "УЧАСТНИКИ");
            if snapshot.guild_members.is_empty() {
                ui.label(RichText::new("Загружаем…").small().color(theme::TEXT_WEAK));
            }
            for member in &snapshot.guild_members {
                let name = if member.is_owner {
                    format!("{} (владелец)", member.username)
                } else {
                    member.username.clone()
                };
                ui.label(name);
            }
            ui.add_space(8.0);

            if snapshot.selected_guild_is_owner {
                self.draw_owner_actions(ui, guild_id, snapshot, intent);
            } else {
                // Владелец сервер не покидает: кнопка показана только
                // обычному участнику.
                if danger_button(ui, "Покинуть сервер").clicked() && snapshot.connected
                {
                    *intent = Some(UiCommand::LeaveGuild { guild_id });
                }
            }
        });
    }

    /// Действия владельца: переименование, создание и отзыв
    /// приглашений, одноразовый показ кода.
    fn draw_owner_actions(
        &mut self,
        ui: &mut Ui,
        guild_id: u64,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        text_field(ui, &mut self.rename_name, "новое название сервера");
        if full_width_primary_button(ui, "Переименовать").clicked()
            && snapshot.connected
            && !self.rename_name.trim().is_empty()
        {
            *intent = Some(UiCommand::RenameGuild {
                guild_id,
                name: self.rename_name.clone(),
            });
            self.rename_name.clear();
        }
        ui.add_space(8.0);

        if full_width_primary_button(ui, "Создать приглашение").clicked() && snapshot.connected
        {
            *intent = Some(UiCommand::CreateInvite { guild_id });
        }

        // Код показывается один раз: пока не создано новое приглашение
        // и не снят выбор, он виден здесь.
        if let Some(code) = &snapshot.last_invite_code {
            ui.add_space(8.0);
            caption(ui, "КОД ПРИГЛАШЕНИЯ (ПОКАЗАН ОДИН РАЗ)");
            code_chip(ui, code);
            ui.label(
                RichText::new("Сохраните код: повторный показ недоступен")
                    .small()
                    .color(theme::TEXT_WEAK),
            );
        }

        if !snapshot.guild_invites.is_empty() {
            ui.add_space(8.0);
            caption(ui, "ДЕЙСТВУЮЩИЕ ПРИГЛАШЕНИЯ");
            for invite in &snapshot.guild_invites {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "Приглашение #{} (до {})",
                        invite.id, invite.expires_at
                    ));
                    if ui.small_button("Отозвать").clicked() && snapshot.connected {
                        *intent = Some(UiCommand::RevokeInvite {
                            invite_id: invite.id,
                        });
                    }
                });
            }
        }

        ui.add_space(8.0);
        ui.colored_label(
            theme::TEXT_WEAK,
            RichText::new("Владелец не может покинуть свой сервер"),
        );
    }

    /// Формы создания сервера и вступления по приглашению.
    fn draw_forms(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        card(ui, |ui| {
            caption(ui, "СОЗДАТЬ СЕРВЕР");
            text_field(ui, &mut self.create_name, "название сервера");
            ui.add_space(10.0);
            if full_width_primary_button(ui, "Создать сервер").clicked()
                && snapshot.connected
                && !self.create_name.trim().is_empty()
            {
                *intent = Some(UiCommand::CreateGuild {
                    name: self.create_name.clone(),
                });
                self.create_name.clear();
            }
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            caption(ui, "ВСТУПИТЬ ПО ПРИГЛАШЕНИЮ");
            text_field(ui, &mut self.join_code, "код приглашения");
            ui.add_space(10.0);
            if full_width_primary_button(ui, "Вступить").clicked()
                && snapshot.connected
                && !self.join_code.trim().is_empty()
            {
                *intent = Some(UiCommand::JoinGuild {
                    code: self.join_code.clone(),
                });
                self.join_code.clear();
            }
        });
    }
}

impl Default for GuildsPanel {
    fn default() -> Self {
        Self::new()
    }
}
