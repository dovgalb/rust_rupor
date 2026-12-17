//! Экран переписки открытой комнаты: история, отправка, черновики,
//! пагинация и восстановление после обрыва.
//!
//! Раскладка: история — область прокрутки (новые сообщения прижаты к
//! низу), под ней — поле ввода в скруглённой рамке. Прокрутка вверх
//! запрашивает старую страницу истории, «К новым сообщениям»
//! возвращает к низу. Заголовок комнаты рисуется заголовком основного
//! экрана, здесь его нет.
//!
//! Буфер черновика редактируется виджетом на месте и зеркалится в
//! состояние (`UpdateDraft`): при смене комнаты буфер пересинхронизируется
//! из черновиков состояния, поэтому быстрое переключение не показывает
//! чужой текст и чужую историю.
//!
//! Отправка: Enter — отправить, Shift+Enter — новая строка. Неотправленные
//! сообщения живут в состоянии отдельными записями (`pending`): статус
//! «отправляется», подтверждение или ошибка с кнопкой «Повторить»
//! (тот же `request_id` и текст — идемпотентность сервера).

use eframe::egui::{self, Key, KeyboardShortcut, Margin, Modifiers, RichText, Ui};
use protocol::MESSAGE_MAX_LEN;

use crate::apps::chat::models::{ChatState, PendingState};
use crate::apps::chat::services::{make_request_id, now_nanos};
use crate::infrastructure::state::{ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::avatar;

/// Высота, зарезервированная под поле ввода чата (поле, подсказка,
/// счётчик, отступы рамки): история занимает оставшуюся высоту
/// центра, поле ввода целиком видно без прокрутки центра.
const INPUT_RESERVE: f32 = 110.0;
/// Минимальная высота истории (очень низкое окно).
const MIN_HISTORY_HEIGHT: f32 = 140.0;
/// Порог «у верхушки списка»: автозагрузка старой страницы.
const TOP_SCROLL_THRESHOLD: f32 = 2.0;
/// Порог «у низу списка»: видимость кнопки «К новым сообщениям».
const BOTTOM_SCROLL_THRESHOLD: f32 = 2.0;
/// Большой офсет прокрутки «к новым сообщениям»: клампится доступным
/// офсетом в том же кадре. Ограничение — арифметика округления egui:
/// заведомо слишком большой офсет (например, `f32::MAX`) переполняет
/// промежуточные вычисления и даёт NaN.
const JUMP_TO_BOTTOM_OFFSET: f32 = 1_000_000.0;
/// Минимальная ширина поля ввода (кнопка «Отправить» справа).
const INPUT_MIN_WIDTH: f32 = 120.0;

pub struct ChatScreen {
    /// Зеркало черновика: буфер, который редактирует виджет на месте.
    draft_text: String,
    /// Комната, к которой принадлежит буфер черновика (при смене
    /// комнаты буфер пересинхронизируется из состояния).
    draft_channel: Option<u64>,
    /// Порядковый счётчик идентификаторов запросов: уникальность двух
    /// отправок в одну и ту же наносекунду.
    request_counter: u32,
    /// «К новым сообщениям»: на следующем кадре прокрутить к низу.
    jump_to_bottom: bool,
    /// Список был у верхушки на прошлом кадре: автозагрузка старой
    /// страницы срабатывает на переходе к верхушке (без цепочки до
    /// исчерпания истории).
    was_at_top: bool,
    /// Высота контента истории на прошлом кадре (коррекция prepend).
    prev_content_height: f32,
    /// ID самого старого сообщения на прошлом кадре (детект prepend).
    prev_oldest_id: Option<u64>,
}

impl ChatScreen {
    pub fn new() -> Self {
        Self {
            draft_text: String::new(),
            draft_channel: None,
            request_counter: 0,
            jump_to_bottom: false,
            was_at_top: false,
            prev_content_height: 0.0,
            prev_oldest_id: None,
        }
    }

    /// Нарисовать экран переписки и добавить намерения пользователя
    /// в `intents`. `center_height` — доступная высота центральной
    /// области (от неё считается высота истории).
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        center_height: f32,
        intents: &mut Vec<UiCommand>,
    ) {
        self.sync_draft(&snapshot.chat);
        let history_height = (center_height - INPUT_RESERVE).max(MIN_HISTORY_HEIGHT);

        match snapshot.chat.channel_id {
            Some(channel_id) => {
                self.draw_conversation(ui, snapshot, channel_id, history_height, intents);
            }
            None => {
                ui.add_space(24.0);
                ui.label(RichText::new("Выберите текстовую комнату").color(theme::TEXT_WEAK));
            }
        }
    }

    /// Смена комнаты: буфер черновика — из черновиков состояния,
    /// показывать свежие сообщения, состояние прокрутки сбросить.
    /// Повторная синхронизация той же комнаты буфер не сбрасывает
    /// (ввод не теряется).
    fn sync_draft(&mut self, chat: &ChatState) {
        if chat.channel_id == self.draft_channel {
            return;
        }
        self.draft_channel = chat.channel_id;
        self.draft_text = chat
            .channel_id
            .and_then(|id| chat.drafts.get(&id).cloned())
            .unwrap_or_default();
        self.jump_to_bottom = true;
        self.was_at_top = false;
        self.prev_content_height = 0.0;
        self.prev_oldest_id = None;
    }

    /// Переписка комнаты: история с прокруткой, действия позиции
    /// списка и поле ввода.
    fn draw_conversation(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        channel_id: u64,
        history_height: f32,
        intents: &mut Vec<UiCommand>,
    ) {
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("chat_history")
            // Высота заполняет зарезервированную область (не сжимается
            // под контент): поле ввода прижато к низу центра.
            .auto_shrink([false, false])
            .max_height(history_height)
            .stick_to_bottom(true);
        if self.jump_to_bottom {
            // Прокрутка к низу: большой офсет клампится доступным
            // офсетом в том же кадре, прилипание к низу возобновляется
            // пересчётом. Кадр отрисован на офсете — перерисовка нужна.
            scroll = scroll.vertical_scroll_offset(JUMP_TO_BOTTOM_OFFSET);
            self.jump_to_bottom = false;
            ui.ctx().request_repaint();
        }
        let output = scroll.show(ui, |ui| {
            self.draw_history(ui, snapshot, intents);
        });

        // Позиция списка: автозагрузка старой страницы у верхушки
        // (на переходе, без цепочки) и «К новым сообщениям» не у низа.
        let scrollable =
            output.content_size.y > output.inner_rect.height() + BOTTOM_SCROLL_THRESHOLD;
        let offset = output.state.clamped_offset().y;
        let at_top = scrollable && offset <= TOP_SCROLL_THRESHOLD;
        let at_bottom = !scrollable
            || offset
                >= output.content_size.y - output.inner_rect.height() - BOTTOM_SCROLL_THRESHOLD;
        if at_top && !self.was_at_top && snapshot.chat.has_older && !snapshot.chat.loading() {
            intents.push(UiCommand::LoadOlderMessages);
        }
        self.was_at_top = at_top;
        if !at_bottom && ui.small_button("К новым сообщениям").clicked() {
            self.jump_to_bottom = true;
        }

        ui.add_space(6.0);
        self.draw_input(ui, snapshot, channel_id, intents);
    }

    /// История и неотправленные сообщения: по возрастанию ID, затем
    /// pending (они свежее загруженных страниц). Prepend старой
    /// страницы компенсирует прокрутку, чтобы читаемые сообщения
    /// оставались на месте.
    fn draw_history(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intents: &mut Vec<UiCommand>,
    ) {
        let chat = &snapshot.chat;
        if chat.messages.is_empty() && chat.pending.is_empty() {
            let hint = if chat.loading() {
                "Загружаем…"
            } else {
                "Сообщений нет — напишите первым"
            };
            ui.label(RichText::new(hint).small().color(theme::TEXT_WEAK));
            return;
        }

        for message in &chat.messages {
            self.draw_message(ui, message);
            ui.add_space(10.0);
        }
        for pending in &chat.pending {
            match &pending.state {
                PendingState::Sending => {
                    self.draw_pending(ui, "Вы", &pending.text, "Отправляется…", None);
                }
                PendingState::Sent { message } => {
                    self.draw_message(ui, message);
                }
                PendingState::Failed { error } => {
                    // Повтор: тот же request_id и текст (идемпотентность
                    // сервера — повтор не создаёт дубль сообщения).
                    let mut retry = false;
                    self.draw_pending(ui, "Вы", &pending.text, error, Some(&mut retry));
                    if retry {
                        intents.push(UiCommand::SendChatMessage {
                            channel_id: pending.channel_id,
                            request_id: pending.request_id.clone(),
                            text: pending.text.clone(),
                        });
                    }
                }
            }
            ui.add_space(10.0);
        }

        // Коррекция prepend: контент вырос вверх — сместить прокрутку
        // на добавленную высоту, чтобы читаемые сообщения не уехали.
        let oldest_id = chat.oldest_id();
        let content_height = ui.min_size().y;
        if self.prev_oldest_id.is_some()
            && self.prev_oldest_id != oldest_id
            && content_height > self.prev_content_height
        {
            let delta = content_height - self.prev_content_height;
            ui.scroll_with_delta(egui::vec2(0.0, -delta));
        }
        self.prev_oldest_id = oldest_id;
        self.prev_content_height = content_height;
    }

    /// Строка сообщения в духе Discord: аватар автора, имя (цвет — по
    /// идентификатору), время и текст с переносом строк.
    fn draw_message(&self, ui: &mut Ui, message: &protocol::ChatMessage) {
        ui.horizontal(|ui| {
            avatar(ui, &message.author_name, message.author_id, 32.0);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&message.author_name)
                            .strong()
                            .color(theme::name_color(message.author_id)),
                    );
                    let time = format_message_time(message.sent_at);
                    if !time.is_empty() {
                        ui.label(RichText::new(time).small().color(theme::TEXT_WEAK));
                    }
                });
                ui.add(egui::Label::new(RichText::new(&message.text)).wrap());
            });
        });
    }

    /// Строка неотправленного сообщения: статус (отправляется / ошибка)
    /// и кнопка «Повторить» для ошибки.
    fn draw_pending(
        &self,
        ui: &mut Ui,
        author: &str,
        text: &str,
        status: &str,
        retry: Option<&mut bool>,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(author).strong());
            ui.label(RichText::new(status).small().color(theme::WARN));
            if let Some(retry) = retry {
                if ui.small_button("Повторить").clicked() {
                    *retry = true;
                }
            }
        });
        ui.add(egui::Label::new(RichText::new(text)).wrap());
    }

    /// Поле ввода в скруглённой рамке: Enter — отправить, Shift+Enter —
    /// новая строка (`return_key` виджета). Счётчик символов — предел
    /// протокола; отправка блокируется для пустого или слишком длинного
    /// текста. Изменения буфера зеркалятся в состояние (`UpdateDraft`).
    fn draw_input(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        channel_id: u64,
        intents: &mut Vec<UiCommand>,
    ) {
        // Флаг отправки виджетами внутри рамки; решение об отправке
        // принимается после рамки (когда черновик зеркален в состояние).
        let mut send = false;
        egui::Frame::new()
            .fill(theme::INPUT_BG)
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let edit = egui::TextEdit::multiline(&mut self.draft_text)
                        .hint_text("Написать сообщение")
                        .desired_width((ui.available_width() - 110.0).max(INPUT_MIN_WIDTH))
                        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
                    let response = ui.add(edit);

                    // Enter при фокусе на поле ввода — отправка
                    // (Shift+Enter вставляет перенос и отправкой не
                    // считается).
                    let enter_pressed =
                        ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
                    if enter_pressed && response.has_focus() {
                        send = true;
                    }

                    if ui
                        .add(
                            egui::Button::new("Отправить")
                                .fill(theme::ACCENT)
                                .corner_radius(egui::CornerRadius::same(6)),
                        )
                        .clicked()
                    {
                        send = true;
                    }
                });

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Enter — отправить, Shift+Enter — новая строка")
                            .small()
                            .color(theme::TEXT_WEAK),
                    );
                    ui.with_layout(
                        eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                        |ui| {
                            let count = self.draft_text.chars().count();
                            let count_color = if count > MESSAGE_MAX_LEN {
                                theme::ERROR
                            } else {
                                theme::TEXT_WEAK
                            };
                            ui.label(
                                RichText::new(format!("{count}/{MESSAGE_MAX_LEN}"))
                                    .small()
                                    .color(count_color),
                            );
                        },
                    );
                });
            });

        // Черновик зеркалится в состояние: расхождение буфера и
        // сохранённого текста — намерение UpdateDraft.
        let stored = snapshot
            .chat
            .drafts
            .get(&channel_id)
            .cloned()
            .unwrap_or_default();
        if stored != self.draft_text {
            intents.push(UiCommand::UpdateDraft {
                channel_id,
                text: self.draft_text.clone(),
            });
        }

        let trimmed = self.draft_text.trim();
        let too_long = trimmed.chars().count() > MESSAGE_MAX_LEN;
        let can_send = snapshot.connected && !trimmed.is_empty() && !too_long;

        if send && can_send {
            let user_id = snapshot.identity.as_ref().map(|id| id.user_id).unwrap_or(0);
            let request_id = make_request_id(user_id, now_nanos(), self.request_counter);
            self.request_counter = self.request_counter.wrapping_add(1);
            intents.push(UiCommand::SendChatMessage {
                channel_id,
                request_id,
                text: trimmed.to_string(),
            });
            // Черновик израсходован отправкой: буфер очищен, состояние
            // очистит сетевой поток (команда SendChatMessage).
            self.draft_text.clear();
        }
    }
}

impl Default for ChatScreen {
    fn default() -> Self {
        Self::new()
    }
}

/// Время сообщения в локальном формате «ЧЧ:ММ». Невалидное значение
/// (до или равно нулю, переполнение) — пустая строка: время не мешает
/// чтению сообщения.
fn format_message_time(sent_at: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(sent_at, 0).single() {
        Some(time) => time.format("%H:%M").to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_is_formatted_or_empty() {
        // Валидное время: формат «ЧЧ:ММ» (5 символов, двоеточие).
        let time = format_message_time(1_700_000_000);
        assert_eq!(time.len(), 5, "{time}");
        assert!(time.contains(':'), "{time}");
        // Невалидное значение: пустая строка (фолбэк без паники).
        assert!(format_message_time(i64::MIN).is_empty());
    }

    #[test]
    fn draft_buffer_resyncs_on_channel_change() {
        // Смена комнаты: буфер берётся из черновиков новой комнаты;
        // повторная синхронизация той же комнаты ввод не сбрасывает.
        let mut screen = ChatScreen::new();
        let chat = ChatState {
            channel_id: Some(10),
            drafts: [(10, "черновик общей".to_string())].into(),
            ..Default::default()
        };
        screen.sync_draft(&chat);
        assert_eq!(screen.draft_text, "черновик общей");
        assert_eq!(screen.draft_channel, Some(10));

        let chat = ChatState {
            channel_id: Some(12),
            ..Default::default()
        };
        screen.sync_draft(&chat);
        assert_eq!(screen.draft_text, "");
        assert_eq!(screen.draft_channel, Some(12));

        screen.draft_text = "печатаю".into();
        screen.sync_draft(&chat);
        assert_eq!(screen.draft_text, "печатаю");
    }
}
