//! Основной экран сообщества (этап 05): навигация по серверу и комнатам.
//!
//! Раскладка: слева список серверов, рядом группы текстовых и
//! голосовых комнат, в центре содержимое, справа сворачиваемый список
//! участников. При узком окне (< [`NARROW_WIDTH`]) второстепенные
//! панели свёрнуты: их открывают кнопки заголовка.
//!
//! Активное голосовое подключение (старая комната, до этапа 08) и
//! раздел комнат по коду — части основного экрана: переключение
//! навигации звонок не завершает. Фиктивные сообщения и «успешный
//! звонок» не показываются: чат появится на этапе 06, голос по
//! комнатам сообществ — на этапе 08.

use eframe::egui::{self, Layout, RichText, Ui};
use protocol::{ChannelInfo, ChannelType};

use crate::infrastructure::state::{ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::{
    caption, card, code_chip, danger_button, full_width_primary_button, primary_button,
    speaking_dot, status_area, text_field,
};

/// Окно уже которого считается узким: второстепенные панели
/// (каналы, участники) свёрнуты до явного открытия.
const NARROW_WIDTH: f32 = 620.0;
/// Ширины панелей основного экрана.
const GUILDS_PANEL_WIDTH: f32 = 130.0;
const CHANNELS_PANEL_WIDTH: f32 = 160.0;
const MEMBERS_PANEL_WIDTH: f32 = 130.0;

pub struct ServerScreen {
    /// Старые комнаты: формы создания и входа по коду.
    room_name: String,
    room_code: String,
    /// Серверы: формы создания и вступления по приглашению.
    create_guild_name: String,
    join_code: String,
    /// Новое название выбранного сервера (переименование владельцем).
    rename_guild_name: String,
    /// Форма создания комнаты владельцем: имя и тип.
    channel_name: String,
    channel_type: ChannelType,
    /// Комната в режиме переименования (владелец): id и буфер.
    renaming: Option<(u64, String)>,
    /// Комната, ожидающая подтверждения удаления (владелец): id.
    confirm_delete: Option<u64>,
    /// Список участников раскрыт (широкое окно).
    pub(crate) members_open: bool,
    /// Узкое окно: панели каналов и участников свёрнуты до кнопки.
    pub(crate) narrow_channels_open: bool,
    pub(crate) narrow_members_open: bool,
}

impl ServerScreen {
    pub fn new() -> Self {
        Self {
            room_name: String::new(),
            room_code: String::new(),
            create_guild_name: String::new(),
            join_code: String::new(),
            rename_guild_name: String::new(),
            channel_name: String::new(),
            channel_type: ChannelType::Text,
            renaming: None,
            confirm_delete: None,
            members_open: true,
            narrow_channels_open: false,
            narrow_members_open: false,
        }
    }

    /// Видимость второстепенных панелей при данной ширине окна
    /// (чистое решение: тестируется без отрисовки). В узком окне
    /// каналы и участники свёрнуты до явного открытия кнопками
    /// заголовка; в широком каналы видны всегда, участники — по
    /// состоянию [`Self::members_open`].
    pub(crate) fn panel_visibility(&self, narrow: bool) -> (bool, bool) {
        if narrow {
            (self.narrow_channels_open, self.narrow_members_open)
        } else {
            (true, self.members_open)
        }
    }

    /// Нарисовать экран и вернуть намерение пользователя, если оно
    /// сформировано.
    pub fn draw(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) -> Option<UiCommand> {
        let mut intent = None;
        let narrow = ui.max_rect().width() < NARROW_WIDTH;
        let (show_channels, show_members) = self.panel_visibility(narrow);

        egui::Panel::top("header").show(ui, |ui| {
            self.draw_header(ui, snapshot, narrow, &mut intent);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            status_area(ui, snapshot);
        });
        egui::Panel::left("guilds")
            .resizable(false)
            .exact_size(GUILDS_PANEL_WIDTH)
            .show(ui, |ui| {
                self.draw_guild_list(ui, snapshot, &mut intent);
            });
        if show_channels {
            egui::Panel::left("channels")
                .resizable(false)
                .exact_size(CHANNELS_PANEL_WIDTH)
                .show(ui, |ui| {
                    self.draw_channels_panel(ui, snapshot, &mut intent);
                });
        }
        if show_members {
            egui::Panel::right("members")
                .resizable(false)
                .exact_size(MEMBERS_PANEL_WIDTH)
                .show(ui, |ui| {
                    self.draw_members_panel(ui, snapshot);
                });
        }

        // Оставшаяся область — центр экрана.
        egui::ScrollArea::vertical().show(ui, |ui| {
            self.draw_center(ui, snapshot, &mut intent);
        });

        intent
    }

    /// Заголовок: пользователь, соединение, переключатели панелей, выход.
    fn draw_header(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        narrow: bool,
        intent: &mut Option<UiCommand>,
    ) {
        ui.horizontal(|ui| {
            let username = snapshot
                .identity
                .as_ref()
                .map(|id| id.username.as_str())
                .unwrap_or("?");
            ui.label(RichText::new(username).strong());

            if !snapshot.connected {
                ui.colored_label(theme::WARN, "нет соединения");
                // Токен для переподключения хранит сетевой поток;
                // UI знает только флаг доступности.
                if snapshot.can_reconnect && ui.button("Переподключиться").clicked()
                {
                    *intent = Some(UiCommand::Reconnect);
                }
            }

            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Выйти").clicked() {
                    *intent = Some(UiCommand::Logout);
                }
                if narrow {
                    if ui.button("Участники").clicked() {
                        self.narrow_members_open = !self.narrow_members_open;
                    }
                    if ui.button("Каналы").clicked() {
                        self.narrow_channels_open = !self.narrow_channels_open;
                    }
                } else {
                    let label = if self.members_open {
                        "Скрыть участников"
                    } else {
                        "Участники"
                    };
                    if ui.button(label).clicked() {
                        self.members_open = !self.members_open;
                    }
                }
            });
        });
    }

    /// Левая панель: список своих серверов. Повторный клик по
    /// выбранному серверу снимает выбор.
    fn draw_guild_list(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        caption(ui, "СЕРВЕРЫ");
        if snapshot.guilds.is_empty() {
            ui.label(
                RichText::new("Вы пока не состоите ни в одном сервере")
                    .small()
                    .color(theme::TEXT_WEAK),
            );
            return;
        }
        let my_id = snapshot.identity.as_ref().map(|id| id.user_id);
        for guild in &snapshot.guilds {
            let selected = snapshot.selected_guild == Some(guild.id);
            let name = if my_id == Some(guild.owner_id) {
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

    /// Панель каналов выбранного сервера: группы «текстовые» и
    /// «голосовые», действия владельца и форма создания.
    fn draw_channels_panel(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        let Some(guild_id) = snapshot.selected_guild else {
            caption(ui, "КАНАЛЫ");
            ui.label(
                RichText::new("Выберите сервер")
                    .small()
                    .color(theme::TEXT_WEAK),
            );
            return;
        };
        caption(ui, "КАНАЛЫ");

        let is_owner = snapshot.selected_guild_is_owner;
        if snapshot.channels.is_empty() {
            ui.label(RichText::new("Загружаем…").small().color(theme::TEXT_WEAK));
        }

        ui.label(RichText::new("Текстовые").small().color(theme::TEXT_WEAK));
        for channel in snapshot
            .channels
            .iter()
            .filter(|c| c.channel_type == ChannelType::Text)
        {
            self.draw_channel_row(ui, snapshot, channel, is_owner, intent);
        }

        ui.add_space(6.0);
        ui.label(RichText::new("Голосовые").small().color(theme::TEXT_WEAK));
        for channel in snapshot
            .channels
            .iter()
            .filter(|c| c.channel_type == ChannelType::Voice)
        {
            // Голосовые комнаты звонком не открываются до этапа 08.
            ui.label(&channel.name);
            if is_owner {
                self.draw_channel_actions(ui, channel.id, &channel.name, intent);
            }
        }

        if is_owner {
            self.draw_create_channel_form(ui, snapshot, guild_id, intent);
        }
    }

    /// Строка текстовой комнаты: выбор открывает её в центре.
    fn draw_channel_row(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        channel: &ChannelInfo,
        is_owner: bool,
        intent: &mut Option<UiCommand>,
    ) {
        let selected = snapshot.selected_channel == Some(channel.id);
        if ui
            .selectable_label(selected, format!("# {}", channel.name))
            .clicked()
        {
            *intent = Some(UiCommand::SelectChannel {
                channel_id: if selected { None } else { Some(channel.id) },
            });
        }
        if is_owner {
            self.draw_channel_actions(ui, channel.id, &channel.name, intent);
        }
    }

    /// Действия владельца над комнатой: переименование (inline-форма)
    /// и удаление (подтверждение — явное второе действие).
    fn draw_channel_actions(
        &mut self,
        ui: &mut Ui,
        channel_id: u64,
        channel_name: &str,
        intent: &mut Option<UiCommand>,
    ) {
        if self
            .renaming
            .as_ref()
            .is_some_and(|(id, _)| *id == channel_id)
        {
            // Переименование: буфер и две кнопки. Решение сохраняется
            // отдельно: буфер заимствован из `self.renaming`.
            let mut send: Option<String> = None;
            let mut cancel = false;
            if let Some((_, buffer)) = self.renaming.as_mut() {
                text_field(ui, buffer, "новое имя");
                ui.horizontal(|ui| {
                    if ui.small_button("Сохранить").clicked() && !buffer.trim().is_empty()
                    {
                        send = Some(buffer.clone());
                    }
                    if ui.small_button("Отмена").clicked() {
                        cancel = true;
                    }
                });
            }
            if send.is_some() || cancel {
                self.renaming = None;
            }
            if let Some(name) = send {
                *intent = Some(UiCommand::RenameChannel { channel_id, name });
            }
            return;
        }

        if self.confirm_delete == Some(channel_id) {
            // Подтверждение удаления: команда уходит только по «Да».
            ui.label(
                RichText::new(format!("Удалить «{channel_name}?"))
                    .small()
                    .color(theme::ERROR),
            );
            ui.horizontal(|ui| {
                if ui.small_button("Да, удалить").clicked() {
                    *intent = Some(UiCommand::DeleteChannel { channel_id });
                    self.confirm_delete = None;
                }
                if ui.small_button("Отмена").clicked() {
                    self.confirm_delete = None;
                }
            });
            return;
        }

        ui.horizontal(|ui| {
            if ui.small_button("Переименовать").clicked() {
                self.renaming = Some((channel_id, channel_name.to_string()));
            }
            if ui.small_button("Удалить").clicked() {
                self.confirm_delete = Some(channel_id);
            }
        });
    }

    /// Форма создания комнаты владельцем: имя и тип.
    fn draw_create_channel_form(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        guild_id: u64,
        intent: &mut Option<UiCommand>,
    ) {
        ui.add_space(8.0);
        caption(ui, "СОЗДАТЬ КОМНАТУ");
        text_field(ui, &mut self.channel_name, "имя комнаты");
        ui.add_space(4.0);
        let mut channel_type = self.channel_type;
        egui::ComboBox::from_id_salt("new_channel_type")
            .selected_text(channel_type_label(self.channel_type))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut channel_type, ChannelType::Text, "текстовая");
                ui.selectable_value(&mut channel_type, ChannelType::Voice, "голосовая");
            });
        self.channel_type = channel_type;
        if ui.button("Создать").clicked()
            && snapshot.connected
            && !self.channel_name.trim().is_empty()
        {
            *intent = Some(UiCommand::CreateChannel {
                guild_id,
                name: self.channel_name.clone(),
                channel_type: self.channel_type,
            });
            self.channel_name.clear();
        }
    }

    /// Правая панель: участники выбранного сервера.
    fn draw_members_panel(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) {
        caption(ui, &format!("УЧАСТНИКИ — {}", snapshot.guild_members.len()));
        if snapshot.guild_members.is_empty() {
            ui.label(RichText::new("Загружаем…").small().color(theme::TEXT_WEAK));
            return;
        }
        for member in &snapshot.guild_members {
            let name = if member.is_owner {
                format!("{} (владелец)", member.username)
            } else {
                member.username.clone()
            };
            ui.label(name);
        }
    }

    /// Центр экрана: голосовое подключение, содержимое сервера и
    /// старый раздел комнат по коду.
    fn draw_center(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        // Активное голосовое подключение (старая комната, до этапа 08).
        if let Some(room) = &snapshot.room {
            self.draw_voice_card(ui, snapshot, room, intent);
            ui.add_space(12.0);
        }

        match snapshot.selected_guild {
            None => self.draw_no_guild(ui, snapshot, intent),
            Some(guild_id) => self.draw_guild_content(ui, snapshot, guild_id, intent),
        }

        ui.add_space(12.0);
        self.draw_legacy_rooms(ui, snapshot, intent);
    }

    /// Пустое состояние: сервер не выбран — объяснение и формы
    /// создания сервера и вступления по приглашению.
    fn draw_no_guild(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        ui.label(RichText::new("Выберите сервер слева").size(18.0).strong());
        ui.add_space(12.0);

        card(ui, |ui| {
            caption(ui, "СОЗДАТЬ СЕРВЕР");
            text_field(ui, &mut self.create_guild_name, "название сервера");
            ui.add_space(10.0);
            if full_width_primary_button(ui, "Создать сервер").clicked()
                && snapshot.connected
                && !self.create_guild_name.trim().is_empty()
            {
                *intent = Some(UiCommand::CreateGuild {
                    name: self.create_guild_name.clone(),
                });
                self.create_guild_name.clear();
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

    /// Содержимое выбранного сервера: открытая комната и управление
    /// сервером (владелец — переименование и приглашения, участник — выход).
    fn draw_guild_content(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        guild_id: u64,
        intent: &mut Option<UiCommand>,
    ) {
        let Some(guild) = snapshot.guilds.iter().find(|g| g.id == guild_id) else {
            return;
        };

        // Открытая текстовая комната: содержимое появится на этапе 06.
        card(ui, |ui| {
            match snapshot
                .selected_channel
                .and_then(|id| snapshot.channels.iter().find(|c| c.id == id))
            {
                Some(channel) => {
                    ui.label(
                        RichText::new(format!("# {}", channel.name))
                            .size(20.0)
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Чат появится на этапе 06: сообщения здесь не показываются")
                            .small()
                            .color(theme::TEXT_WEAK),
                    );
                }
                None => {
                    ui.label(
                        RichText::new("Выберите текстовую комнату")
                            .small()
                            .color(theme::TEXT_WEAK),
                    );
                }
            }
        });
        ui.add_space(12.0);

        // Управление сервером.
        card(ui, |ui| {
            caption(ui, "СЕРВЕР");
            ui.label(RichText::new(&guild.name).size(18.0).strong());
            ui.add_space(8.0);
            if snapshot.selected_guild_is_owner {
                self.draw_owner_guild_actions(ui, guild_id, snapshot, intent);
            } else if danger_button(ui, "Покинуть сервер").clicked() && snapshot.connected
            {
                *intent = Some(UiCommand::LeaveGuild { guild_id });
            }
        });
    }

    /// Действия владельца сервера: переименование, создание и отзыв
    /// приглашений, одноразовый показ кода.
    fn draw_owner_guild_actions(
        &mut self,
        ui: &mut Ui,
        guild_id: u64,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        text_field(ui, &mut self.rename_guild_name, "новое название сервера");
        if full_width_primary_button(ui, "Переименовать").clicked()
            && snapshot.connected
            && !self.rename_guild_name.trim().is_empty()
        {
            *intent = Some(UiCommand::RenameGuild {
                guild_id,
                name: self.rename_guild_name.clone(),
            });
            self.rename_guild_name.clear();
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

    /// Активное голосовое подключение (старая комната): состав,
    /// mute и выход. Навигация по серверу его не завершает.
    fn draw_voice_card(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        room: &crate::infrastructure::state::ActiveRoom,
        intent: &mut Option<UiCommand>,
    ) {
        card(ui, |ui| {
            caption(ui, "ГОЛОС (СТАРЫЕ КОМНАТЫ, ДО ЭТАПА 08)");
            ui.label(RichText::new(&room.info.name).size(18.0).strong());
            ui.add_space(6.0);
            for member in &room.members {
                let speaking = snapshot.speaking.contains(&member.user_id);
                ui.horizontal(|ui| {
                    speaking_dot(ui, speaking);
                    let mut text = RichText::new(&member.username);
                    if speaking {
                        text = text.color(theme::SPEAKING).strong();
                    }
                    ui.label(text);
                    if member.muted {
                        ui.label(
                            RichText::new("микрофон выключен")
                                .small()
                                .color(theme::TEXT_WEAK),
                        );
                    }
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if snapshot.muted {
                    if primary_button(ui, "Включить микрофон").clicked() {
                        *intent = Some(UiCommand::SetMuted(false));
                    }
                } else if ui.button("Выключить микрофон").clicked() {
                    *intent = Some(UiCommand::SetMuted(true));
                }
                if danger_button(ui, "Покинуть комнату").clicked() {
                    *intent = Some(UiCommand::LeaveRoom);
                }
            });
        });
    }

    /// Старый раздел комнат по коду: создание и вход в голос
    /// (перенос на сообщества — этап 08).
    fn draw_legacy_rooms(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intent: &mut Option<UiCommand>,
    ) {
        card(ui, |ui| {
            caption(ui, "КОМНАТЫ ПО КОДУ (ВХОД В ГОЛОС, ДО ЭТАПА 08)");
            text_field(ui, &mut self.room_name, "название комнаты");
            ui.add_space(10.0);
            if full_width_primary_button(ui, "Создать комнату").clicked() && snapshot.connected
            {
                *intent = Some(UiCommand::CreateRoom {
                    name: self.room_name.clone(),
                });
            }
            ui.add_space(12.0);
            text_field(ui, &mut self.room_code, "код из 6 символов");
            ui.add_space(10.0);
            if full_width_primary_button(ui, "Войти в комнату").clicked() && snapshot.connected
            {
                *intent = Some(UiCommand::JoinRoom {
                    code: self.room_code.clone(),
                });
            }
        });
    }
}

impl Default for ServerScreen {
    fn default() -> Self {
        Self::new()
    }
}

fn channel_type_label(channel_type: ChannelType) -> &'static str {
    match channel_type {
        ChannelType::Text => "текстовая",
        ChannelType::Voice => "голосовая",
    }
}
