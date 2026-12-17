//! Основной экран сообщества в раскладке Discord: полоса серверов,
//! панель каналов с панелью пользователя снизу, переписка в центре,
//! список участников справа.
//!
//! Полоса серверов: иконки своих серверов (инициал, выбранный —
//! акцент с пиллю) и кнопка «+» (создать сервер или вступить). Панель
//! каналов: заголовок сервера (владелец — управление сервером,
//! участник — выход), группы текстовых и голосовых комнат с кнопкой
//! создания, панель активного звонка. При узком окне
//! (< [`NARROW_WIDTH`]) панели каналов и участников свёрнуты: их
//! открывают кнопки заголовка, а настройки и выход видны в заголовке.
//!
//! Голосовой звонок — часть основного экрана: панель звонка видна из
//! любого чата, навигация по серверу звонок не завершает. Открытая
//! текстовая комната — экран переписки приложения чата; клик по
//! голосовой комнате подключает голос к ней.

use eframe::egui::{self, CornerRadius, Layout, RichText, Ui};
use protocol::{ChannelInfo, ChannelType};

use crate::apps::chat::views::ChatScreen;
use crate::infrastructure::state::{ActiveCall, ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::{
    self, avatar, caption, card, code_chip, full_width_primary_button, guild_icon, icon_button,
    logout_button, paint_pencil_icon, paint_trash_icon, settings_button, speaking_dot, status_area,
    text_field,
};

/// Окно уже которого считается узким: второстепенные панели
/// (каналы, участники) свёрнуты до явного открытия.
const NARROW_WIDTH: f32 = 820.0;
/// Ширины панелей основного экрана.
const RAIL_WIDTH: f32 = 72.0;
const SIDEBAR_WIDTH: f32 = 220.0;
const MEMBERS_PANEL_WIDTH: f32 = 180.0;
/// Высота строки канала в панели каналов.
const CHANNEL_ROW_HEIGHT: f32 = 28.0;
/// Максимальная длина отображаемого имени (символов): длинные имена
/// обрезаются, чтобы строка не растягивала панель.
const MAX_NAME_CHARS: usize = 22;

pub struct ServerScreen {
    /// Серверы: формы создания и вступления по приглашению.
    create_guild_name: String,
    join_code: String,
    /// Новое название выбранного сервера (переименование владельцем).
    rename_guild_name: String,
    /// Новая комната (создание владельцем): имя; тип предзадан
    /// группой (`creating_channel`).
    channel_name: String,
    creating_channel: Option<ChannelType>,
    /// Комната в режиме переименования (владелец): id и буфер.
    renaming: Option<(u64, String)>,
    /// Комната, ожидающая подтверждения удаления (владелец): id.
    confirm_delete: Option<u64>,
    /// Окно «Управление сервером» (владелец): переименование и
    /// приглашения.
    manage_guild_open: bool,
    /// Экран переписки открытой комнаты (история, отправка, черновики).
    chat: ChatScreen,
    /// Пользователь нажал «Настройки»: оболочка считывает флаг и
    /// открывает экран настроек.
    pub(crate) settings_open_clicked: bool,
    /// Список участников раскрыт (широкое окно).
    pub(crate) members_open: bool,
    /// Узкое окно: панели каналов и участников свёрнуты до кнопки.
    pub(crate) narrow_channels_open: bool,
    pub(crate) narrow_members_open: bool,
}

impl ServerScreen {
    pub fn new() -> Self {
        Self {
            create_guild_name: String::new(),
            join_code: String::new(),
            rename_guild_name: String::new(),
            channel_name: String::new(),
            creating_channel: None,
            renaming: None,
            confirm_delete: None,
            manage_guild_open: false,
            chat: ChatScreen::new(),
            settings_open_clicked: false,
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

    /// Нарисовать экран и вернуть намерения пользователя, сформированные
    /// за кадр (за один кадр возможно несколько: навигация и чат).
    pub fn draw(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) -> Vec<UiCommand> {
        let mut intents = Vec::new();
        let narrow = ui.max_rect().width() < NARROW_WIDTH;
        let (show_channels, show_members) = self.panel_visibility(narrow);

        egui::Panel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::symmetric(14, 8)),
            )
            .show(ui, |ui| {
                self.draw_header(ui, snapshot, narrow, &mut intents);
            });
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::symmetric(14, 4)),
            )
            .show(ui, |ui| {
                status_area(ui, snapshot);
            });
        egui::Panel::left("rail")
            .resizable(false)
            .exact_size(RAIL_WIDTH)
            .frame(egui::Frame::new().fill(theme::RAIL_BG))
            .show(ui, |ui| {
                self.draw_rail(ui, snapshot, &mut intents);
            });
        if show_channels {
            egui::Panel::left("channels")
                .resizable(false)
                .exact_size(SIDEBAR_WIDTH)
                .frame(
                    egui::Frame::new()
                        .fill(theme::SIDEBAR_BG)
                        .inner_margin(egui::Margin::symmetric(8, 8)),
                )
                .show(ui, |ui| {
                    self.draw_sidebar(ui, snapshot, &mut intents);
                });
        }
        if show_members {
            egui::Panel::right("members")
                .resizable(false)
                .exact_size(MEMBERS_PANEL_WIDTH)
                .frame(
                    egui::Frame::new()
                        .fill(theme::SIDEBAR_BG)
                        .inner_margin(egui::Margin::symmetric(10, 8)),
                )
                .show(ui, |ui| {
                    self.draw_members_panel(ui, snapshot);
                });
        }

        // Высота центра после панелей: история чата занимает её часть
        // (остальное резервируется под поле ввода чата). Центр
        // заполняет оставшуюся область полностью (фон — тема);
        // прокрутка включается, только если содержимое не помещается
        // (очень длинный черновик растит поле ввода выше резерва).
        egui::Frame::new()
            .fill(theme::BG)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                let total_height = ui.available_height();
                ui.set_height(total_height);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(total_height)
                    .show(ui, |ui| {
                        // Узкое окно: панель каналов свёрнута — звонок
                        // виден в центре экрана (его высота вычитается
                        // из высоты контента ниже).
                        if !show_channels {
                            if let Some(call) = &snapshot.call {
                                self.draw_call_panel(ui, snapshot, call, &mut intents);
                                ui.add_space(10.0);
                            }
                        }
                        self.draw_center(ui, snapshot, ui.available_height(), &mut intents);
                    });
            });

        // Окно управления сервером (владелец): поверх основного экрана.
        // Без выбранного сервера окно закрыто (флаг сброшен).
        if snapshot.selected_guild.is_none() {
            self.manage_guild_open = false;
        }
        if self.manage_guild_open {
            if let Some(guild_id) = snapshot.selected_guild {
                self.draw_manage_guild_window(ui, snapshot, guild_id, &mut intents);
            }
        }

        intents
    }

    /// Заголовок: место (комната или сервер), соединение, переключатели
    /// панелей; в узком окне — также профиль, настройки и выход.
    fn draw_header(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        narrow: bool,
        intents: &mut Vec<UiCommand>,
    ) {
        ui.horizontal(|ui| {
            if narrow {
                let username = snapshot
                    .identity
                    .as_ref()
                    .map(|id| id.username.as_str())
                    .unwrap_or("?");
                ui.label(RichText::new(username).strong());
            } else {
                let location = self.location_label(snapshot);
                ui.label(RichText::new(location).strong());
            }

            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if !snapshot.connected {
                    // Токен для переподключения хранит сетевой поток;
                    // UI знает только флаг доступности.
                    if snapshot.can_reconnect && ui.button("Переподключиться").clicked()
                    {
                        intents.push(UiCommand::Reconnect);
                    }
                    ui.colored_label(theme::WARN, "нет соединения");
                } else {
                    ui.colored_label(theme::TEXT_WEAK, "подключено");
                }
                if narrow {
                    if ui.button("Выйти").clicked() {
                        intents.push(UiCommand::Logout);
                    }
                    if ui.button("Настройки").clicked() {
                        self.settings_open_clicked = true;
                    }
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

    /// Название места в заголовке: открытая комната, иначе сервер.
    fn location_label(&self, snapshot: &ClientSnapshot) -> String {
        if let Some(channel_id) = snapshot.selected_channel {
            if let Some(channel) = snapshot.channels.iter().find(|c| c.id == channel_id) {
                return format!("# {}", channel.name);
            }
        }
        if let Some(guild_id) = snapshot.selected_guild {
            if let Some(guild) = snapshot.guilds.iter().find(|g| g.id == guild_id) {
                return guild.name.clone();
            }
        }
        "Rupor".into()
    }

    /// Полоса серверов: иконки своих серверов и кнопка «+»
    /// (создать сервер или вступить по приглашению).
    fn draw_rail(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot, intents: &mut Vec<UiCommand>) {
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            for guild in &snapshot.guilds {
                let selected = snapshot.selected_guild == Some(guild.id);
                if guild_icon(ui, &guild.name, selected) {
                    intents.push(UiCommand::SelectGuild {
                        guild_id: if selected { None } else { Some(guild.id) },
                    });
                }
                ui.add_space(8.0);
            }
            // Кнопка «+»: форма создания сервера и вступления в центре.
            let plus = ui.add(
                egui::Button::new(RichText::new("+").strong().size(22.0))
                    .fill(theme::RAIL_ICON_BG)
                    .min_size(egui::vec2(48.0, 48.0))
                    .corner_radius(CornerRadius::same(16)),
            );
            if plus
                .on_hover_text("Создать сервер или присоединиться")
                .clicked()
            {
                intents.push(UiCommand::SelectGuild { guild_id: None });
            }
        });
    }

    /// Панель каналов: звонок (если активен), заголовок сервера,
    /// группы комнат и панель пользователя снизу.
    fn draw_sidebar(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intents: &mut Vec<UiCommand>,
    ) {
        ui.vertical(|ui| {
            // Верх: прокручиваемая область; низ: панель пользователя.
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(ui.available_height() - crate::ui::widgets::USER_PANEL_HEIGHT - 12.0)
                .show(ui, |ui| {
                    if let Some(call) = snapshot.call.clone() {
                        self.draw_call_panel(ui, snapshot, &call, intents);
                        ui.add_space(8.0);
                    }
                    match snapshot.selected_guild {
                        Some(guild_id) => {
                            self.draw_guild_header(ui, snapshot, guild_id, intents);
                            self.draw_channel_groups(ui, snapshot, guild_id, intents);
                        }
                        None => {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("Выберите сервер в полосе слева")
                                    .small()
                                    .color(theme::TEXT_WEAK),
                            );
                        }
                    }
                });
            ui.add_space(4.0);
            ui.separator();
            self.draw_user_panel(ui, snapshot, intents);
        });
    }

    /// Заголовок сервера в панели каналов: имя, управление (владелец —
    /// окно управления сервером, участник — выход).
    fn draw_guild_header(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        guild_id: u64,
        intents: &mut Vec<UiCommand>,
    ) {
        let Some(guild) = snapshot.guilds.iter().find(|g| g.id == guild_id) else {
            return;
        };
        ui.horizontal(|ui| {
            // Короткое имя: заголовок крупнее строк списка, иконка
            // справа не вытесняется длинным названием.
            ui.label(
                RichText::new(truncate_to(&guild.name, 16))
                    .strong()
                    .size(16.0),
            );
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if snapshot.selected_guild_is_owner {
                    if icon_button(ui, "Управление сервером", 28.0, paint_gear_icon).clicked()
                    {
                        self.manage_guild_open = true;
                    }
                } else if widgets::guild_leave_button(ui).clicked() && snapshot.connected {
                    intents.push(UiCommand::LeaveGuild { guild_id });
                }
            });
        });
        ui.add_space(6.0);
    }

    /// Группы комнат: текстовые и голосовые, кнопка создания (владелец)
    /// и инлайновая форма новой комнаты.
    fn draw_channel_groups(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        guild_id: u64,
        intents: &mut Vec<UiCommand>,
    ) {
        let is_owner = snapshot.selected_guild_is_owner;
        if snapshot.channels.is_empty() && self.creating_channel.is_none() {
            ui.label(RichText::new("Загружаем…").small().color(theme::TEXT_WEAK));
        }

        // Кнопки «+» групп: тип новой комнаты предзадан группой.
        let mut plus_clicked: Option<ChannelType> = None;
        let text_plus = is_owner
            && ui
                .horizontal(|ui| {
                    caption(ui, "ТЕКСТОВЫЕ");
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.small_button("+")
                            .on_hover_text("Создать текстовую комнату")
                            .clicked()
                    })
                    .inner
                })
                .inner;
        if text_plus {
            plus_clicked = Some(ChannelType::Text);
        }
        for channel in snapshot
            .channels
            .iter()
            .filter(|c| c.channel_type == ChannelType::Text)
        {
            self.draw_channel_row(ui, snapshot, channel, is_owner, intents);
        }

        ui.add_space(6.0);
        let voice_plus = is_owner
            && ui
                .horizontal(|ui| {
                    caption(ui, "ГОЛОСОВЫЕ");
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.small_button("+")
                            .on_hover_text("Создать голосовую комнату")
                            .clicked()
                    })
                    .inner
                })
                .inner;
        if voice_plus {
            plus_clicked = Some(ChannelType::Voice);
        }
        for channel in snapshot
            .channels
            .iter()
            .filter(|c| c.channel_type == ChannelType::Voice)
        {
            // Клик по голосовой комнате подключает голос к ней;
            // повторный клик по активному каналу ничего не делает
            // (выход — кнопка «Отключиться» на панели звонка).
            self.draw_channel_row(ui, snapshot, channel, is_owner, intents);
        }

        if let Some(channel_type) = plus_clicked {
            self.creating_channel = Some(channel_type);
        }
        if let Some(channel_type) = self.creating_channel {
            self.draw_create_channel_form(ui, snapshot, guild_id, channel_type, intents);
        }
    }

    /// Строка комнаты: иконка (# или динамик), имя, действия владельца
    /// при наведении. Клик: текстовая — открыть, голосовая — войти.
    fn draw_channel_row(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        channel: &ChannelInfo,
        is_owner: bool,
        intents: &mut Vec<UiCommand>,
    ) {
        let in_call = snapshot
            .call
            .as_ref()
            .is_some_and(|call| call.channel_id == channel.id);
        let selected = match channel.channel_type {
            ChannelType::Text => snapshot.selected_channel == Some(channel.id),
            ChannelType::Voice => in_call,
        };
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), CHANNEL_ROW_HEIGHT),
            egui::Sense::click(),
        );
        let bg = if selected {
            theme::SELECTED_BG
        } else if response.hovered() {
            theme::HOVER_BG
        } else {
            egui::Color32::TRANSPARENT
        };
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
        }

        // Иконка комнаты: # для текстовой, динамик для голосовой.
        let icon_x = rect.min.x + 8.0;
        if channel.channel_type == ChannelType::Text {
            ui.painter().text(
                egui::pos2(icon_x, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "#",
                egui::FontId::proportional(14.0),
                theme::TEXT_WEAK,
            );
        } else {
            let triangle_y = rect.center().y;
            let points = vec![
                egui::pos2(icon_x, triangle_y - 5.0),
                egui::pos2(icon_x, triangle_y + 5.0),
                egui::pos2(icon_x + 9.0, triangle_y),
            ];
            ui.painter().add(egui::Shape::convex_polygon(
                points,
                if selected {
                    theme::SPEAKING
                } else {
                    theme::TEXT_WEAK
                },
                egui::Stroke::NONE,
            ));
        }
        ui.painter().text(
            egui::pos2(rect.min.x + 26.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            truncate(&channel.name),
            egui::FontId::proportional(14.0),
            if selected {
                theme::TEXT
            } else {
                theme::TEXT_WEAK
            },
        );

        if response.clicked() {
            match channel.channel_type {
                ChannelType::Text => intents.push(UiCommand::SelectChannel {
                    channel_id: if selected { None } else { Some(channel.id) },
                }),
                ChannelType::Voice => {
                    if !in_call && snapshot.connected {
                        intents.push(UiCommand::JoinVoiceChannel {
                            channel_id: channel.id,
                        });
                    }
                }
            }
        }

        // Действия владельца при наведении: переименование и удаление
        // (ручная раскладка: кнопки не занимают место строки в покое).
        if is_owner && response.hovered() {
            let center_y = rect.center().y;
            let delete_rect = egui::Rect::from_min_size(
                egui::pos2(rect.max.x - 32.0, center_y - 12.0),
                egui::vec2(24.0, 24.0),
            );
            let delete_id = ui.scope_id().with(("channel_delete", channel.id));
            let delete_resp = ui.interact(delete_rect, delete_id, egui::Sense::click());
            ui.painter()
                .rect_filled(delete_rect, CornerRadius::same(4), theme::DANGER);
            paint_trash_icon(ui.painter(), delete_rect);
            if delete_resp.on_hover_text("Удалить комнату").clicked() {
                self.confirm_delete = Some(channel.id);
            }

            let rename_rect = egui::Rect::from_min_size(
                egui::pos2(delete_rect.min.x - 28.0, center_y - 12.0),
                egui::vec2(24.0, 24.0),
            );
            let rename_id = ui.scope_id().with(("channel_rename", channel.id));
            let rename_resp = ui.interact(rename_rect, rename_id, egui::Sense::click());
            ui.painter()
                .rect_filled(rename_rect, CornerRadius::same(4), theme::BUTTON_BG);
            paint_pencil_icon(ui.painter(), rename_rect);
            if rename_resp.on_hover_text("Переименовать").clicked() {
                self.renaming = Some((channel.id, channel.name.clone()));
            }
        }

        // Инлайновая форма под строкой: переименование или подтверждение
        // удаления (явное второе действие).
        if self
            .renaming
            .as_ref()
            .is_some_and(|(id, _)| *id == channel.id)
        {
            self.draw_rename_form(ui, channel.id, intents);
        } else if self.confirm_delete == Some(channel.id) {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Удалить «{}?»", channel.name))
                        .small()
                        .color(theme::ERROR),
                );
                let mut confirmed = false;
                let mut cancelled = false;
                if ui.small_button("Да, удалить").clicked() {
                    confirmed = true;
                }
                if ui.small_button("Отмена").clicked() {
                    cancelled = true;
                }
                if confirmed {
                    intents.push(UiCommand::DeleteChannel {
                        channel_id: channel.id,
                    });
                    self.confirm_delete = None;
                } else if cancelled {
                    self.confirm_delete = None;
                }
            });
        }
    }

    /// Инлайновая переименование комнаты: буфер и две кнопки.
    fn draw_rename_form(&mut self, ui: &mut Ui, channel_id: u64, intents: &mut Vec<UiCommand>) {
        let mut send: Option<String> = None;
        let mut cancel = false;
        if let Some((_, buffer)) = self.renaming.as_mut() {
            text_field(ui, buffer, "новое имя");
            ui.horizontal(|ui| {
                if ui.small_button("Сохранить").clicked() && !buffer.trim().is_empty() {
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
            intents.push(UiCommand::RenameChannel { channel_id, name });
        }
    }

    /// Инлайновая форма создания комнаты: имя и готовая кнопка; тип
    /// предзадан группой, в которой нажата «+».
    fn draw_create_channel_form(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        guild_id: u64,
        channel_type: ChannelType,
        intents: &mut Vec<UiCommand>,
    ) {
        ui.add_space(4.0);
        caption(
            ui,
            &format!("НОВАЯ КОМНАТА ({})", channel_type_label(channel_type)),
        );
        text_field(ui, &mut self.channel_name, "имя комнаты");
        let mut created = false;
        let mut cancelled = false;
        ui.horizontal(|ui| {
            if ui.small_button("Создать").clicked() {
                created = true;
            }
            if ui.small_button("Отмена").clicked() {
                cancelled = true;
            }
        });
        if created && snapshot.connected && !self.channel_name.trim().is_empty() {
            intents.push(UiCommand::CreateChannel {
                guild_id,
                name: self.channel_name.clone(),
                channel_type,
            });
            self.channel_name.clear();
            self.creating_channel = None;
        } else if cancelled {
            self.creating_channel = None;
            self.channel_name.clear();
        }
    }

    /// Панель пользователя снизу панели каналов: аватар, имя, статус
    /// соединения и кнопки «Настройки» / «Выйти».
    fn draw_user_panel(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intents: &mut Vec<UiCommand>,
    ) {
        let (username, user_id) = snapshot
            .identity
            .as_ref()
            .map(|id| (id.username.as_str(), id.user_id))
            .unwrap_or(("?", 0));
        ui.horizontal(|ui| {
            avatar(ui, username, user_id, crate::ui::widgets::PANEL_AVATAR_SIZE);
            ui.vertical(|ui| {
                // Короткое имя: панель у́же, кнопки справа не вытесняются.
                ui.label(RichText::new(truncate_to(username, 12)).strong());
                if snapshot.connected {
                    ui.label(RichText::new("в сети").small().color(theme::TEXT_WEAK));
                } else {
                    ui.label(RichText::new("нет соединения").small().color(theme::WARN));
                }
            });
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if logout_button(ui).clicked() {
                    intents.push(UiCommand::Logout);
                }
                if settings_button(ui).clicked() {
                    self.settings_open_clicked = true;
                }
            });
        });
    }

    /// Правая панель: участники выбранного сервера. Говорящие в звонке
    /// подсвечены зелёным.
    fn draw_members_panel(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) {
        caption(ui, &format!("УЧАСТНИКИ — {}", snapshot.guild_members.len()));
        ui.add_space(4.0);
        if snapshot.guild_members.is_empty() {
            ui.label(RichText::new("Загружаем…").small().color(theme::TEXT_WEAK));
            return;
        }
        for member in &snapshot.guild_members {
            let speaking = snapshot.speaking.contains(&member.user_id);
            ui.horizontal(|ui| {
                avatar(ui, &member.username, member.user_id, 24.0);
                let mut text =
                    RichText::new(truncate_to(&member.username, 12)).color(if speaking {
                        theme::SPEAKING
                    } else {
                        theme::TEXT
                    });
                if speaking {
                    text = text.strong();
                }
                ui.label(text);
                if member.is_owner {
                    ui.label(RichText::new("(владелец)").small().color(theme::TEXT_WEAK));
                }
            });
            ui.add_space(2.0);
        }
    }

    /// Центр экрана: содержимое сервера (переписка, создание сервера
    /// или приветствие). Панель звонка в широком окне живёт в панели
    /// каналов, в узком рисуется сверху центра.
    fn draw_center(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        center_height: f32,
        intents: &mut Vec<UiCommand>,
    ) {
        match snapshot.selected_guild {
            None => self.draw_no_guild(ui, snapshot, intents),
            Some(_) => {
                self.draw_guild_content(ui, snapshot, center_height, intents);
            }
        }
    }

    /// Пустое состояние: сервер не выбран — объяснение и формы
    /// создания сервера и вступления по приглашению.
    fn draw_no_guild(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intents: &mut Vec<UiCommand>,
    ) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(24.0);
            ui.label(
                RichText::new("Присоединяйтесь к серверу")
                    .size(20.0)
                    .strong(),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Создайте свой сервер или вступите по коду приглашения")
                    .color(theme::TEXT_WEAK),
            );
            ui.add_space(16.0);

            card(ui, |ui| {
                caption(ui, "СОЗДАТЬ СЕРВЕР");
                text_field(ui, &mut self.create_guild_name, "название сервера");
                ui.add_space(10.0);
                if full_width_primary_button(ui, "Создать сервер").clicked()
                    && snapshot.connected
                    && !self.create_guild_name.trim().is_empty()
                {
                    intents.push(UiCommand::CreateGuild {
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
                    intents.push(UiCommand::JoinGuild {
                        code: self.join_code.clone(),
                    });
                    self.join_code.clear();
                }
            });
        });
    }

    /// Содержимое выбранного сервера: открытая комната (переписка)
    /// или приветствие без выбранной комнаты.
    fn draw_guild_content(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        center_height: f32,
        intents: &mut Vec<UiCommand>,
    ) {
        if snapshot
            .selected_channel
            .is_some_and(|id| snapshot.channels.iter().any(|c| c.id == id))
        {
            self.chat.draw(ui, snapshot, center_height, intents);
        } else if snapshot.channels.is_empty() {
            ui.label(RichText::new("Загружаем комнаты сервера…").color(theme::TEXT_WEAK));
        } else {
            ui.add_space(24.0);
            ui.label(
                RichText::new("Выберите текстовую комнату слева")
                    .size(18.0)
                    .strong(),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Голосовые комнаты подключаются кликом: звонок виден на панели слева",
                )
                .color(theme::TEXT_WEAK),
            );
        }
    }

    /// Окно «Управление сервером» (владелец): переименование сервера,
    /// создание и отзыв приглашений, одноразовый показ кода.
    fn draw_manage_guild_window(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        guild_id: u64,
        intents: &mut Vec<UiCommand>,
    ) {
        let mut open = self.manage_guild_open;
        egui::Window::new("Управление сервером")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(380.0)
            .show(ui.ctx(), |ui| {
                caption(ui, "ПЕРЕИМЕНОВАНИЕ СЕРВЕРА");
                text_field(ui, &mut self.rename_guild_name, "новое название сервера");
                if full_width_primary_button(ui, "Переименовать").clicked()
                    && snapshot.connected
                    && !self.rename_guild_name.trim().is_empty()
                {
                    intents.push(UiCommand::RenameGuild {
                        guild_id,
                        name: self.rename_guild_name.clone(),
                    });
                    self.rename_guild_name.clear();
                }
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);

                caption(ui, "ПРИГЛАШЕНИЯ");
                if full_width_primary_button(ui, "Создать приглашение").clicked()
                    && snapshot.connected
                {
                    intents.push(UiCommand::CreateInvite { guild_id });
                }
                // Код показывается один раз: пока не создано новое
                // приглашение, он виден здесь.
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
                                intents.push(UiCommand::RevokeInvite {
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
            });
        if !open {
            self.manage_guild_open = false;
        }
    }

    /// Панель активного звонка: сервер и канал, участники с
    /// подсветкой говорящего, mute и выход. Видна из любого чата:
    /// навигация по серверу звонок не завершает.
    fn draw_call_panel(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        call: &ActiveCall,
        intents: &mut Vec<UiCommand>,
    ) {
        egui::Frame::new()
            .fill(theme::RAIL_BG)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                let guild_name = snapshot
                    .guilds
                    .iter()
                    .find(|g| g.id == call.guild_id)
                    .map(|g| g.name.as_str())
                    .unwrap_or("сервер");
                caption(ui, &format!("ЗВОНОК — {guild_name} / {}", call.name));
                for member in &call.members {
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
                ui.add_space(6.0);
                // Кнопки в столбик на всю ширину панели: горизонтальный
                // ряд не помещается в узкую панель каналов.
                let mute_label = if snapshot.muted {
                    "Включить микрофон"
                } else {
                    "Выключить микрофон"
                };
                if ui
                    .add_sized([ui.available_width(), 0.0], egui::Button::new(mute_label))
                    .clicked()
                {
                    intents.push(UiCommand::SetMuted(!snapshot.muted));
                }
                if ui
                    .add_sized(
                        [ui.available_width(), 0.0],
                        egui::Button::new("Отключиться").fill(theme::DANGER),
                    )
                    .clicked()
                {
                    intents.push(UiCommand::LeaveVoiceChannel);
                }
            });
    }
}

impl Default for ServerScreen {
    fn default() -> Self {
        Self::new()
    }
}

/// Имя с обрезкой до [`MAX_NAME_CHARS`] символов (многоточие).
fn truncate(name: &str) -> String {
    truncate_to(name, MAX_NAME_CHARS)
}

/// Имя с обрезкой до `max_chars` символов (многоточие): длинные имена
/// в узких панелях не вытесняют соседние виджеты.
fn truncate_to(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    let mut cut: String = name.chars().take(max_chars.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

fn channel_type_label(channel_type: ChannelType) -> &'static str {
    match channel_type {
        ChannelType::Text => "текстовая",
        ChannelType::Voice => "голосовая",
    }
}

/// Значок управления сервером: шестерёнка (упрощённая — круг с зубцами).
fn paint_gear_icon(painter: &egui::Painter, rect: egui::Rect) {
    let stroke = egui::Stroke::new(1.5, theme::TEXT);
    let center = rect.center();
    painter.circle_filled(center, 4.0, theme::TEXT);
    painter.circle_stroke(center, 7.0, stroke);
    for angle in [
        0.0,
        std::f32::consts::PI / 2.0,
        std::f32::consts::PI,
        1.5 * std::f32::consts::PI,
    ] {
        let dx = angle.cos() * 9.0;
        let dy = angle.sin() * 9.0;
        painter.line_segment(
            [
                egui::pos2(center.x + dx * 0.65, center.y + dy * 0.65),
                egui::pos2(center.x + dx, center.y + dy),
            ],
            stroke,
        );
    }
}
