//! Общие элементы экранов: колонка, карточки, поля, кнопки, индикаторы.
//!
//! Раскладка: центрированная колонка фиксированной ширины на каждом
//! экране; цвета и отступы берутся из [`super::theme`].

use eframe::egui::{self, CornerRadius, Margin, RichText, Ui};

use crate::infrastructure::state::ClientSnapshot;
use crate::ui::theme;

/// Ширина центральной колонки, общая для всех экранов.
pub const COLUMN_WIDTH: f32 = 420.0;
/// Внутренний отступ карточек-секций.
pub const CARD_PADDING: i8 = 18;
/// Минимальная ширина кнопок действий («Войти», «Покинуть комнату»).
pub const ACTION_BUTTON_WIDTH: f32 = 150.0;
/// Размер области индикатора «говорит».
pub const SPEAKING_DOT_SIZE: f32 = 14.0;

/// Центрированная колонка фиксированной ширины: горизонтальная строка
/// центрирует содержимое по главной оси, поэтому достаточно
/// ограничить ширину колонки.
pub fn column<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.vertical_centered_justified(|ui| {
            ui.set_width(COLUMN_WIDTH);
            add_contents(ui)
        })
        .inner
    })
    .inner
}

/// Карточка-секция: фон, скругления и внутренний отступ.
/// Содержимое выравнивается по левому краю: подписи и кнопки
/// в карточках не должны наследовать центрирование колонки.
pub fn card<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::CARD)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(CARD_PADDING))
        .show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), add_contents)
                .inner
        })
        .inner
}

/// Мелкая подпись над полем ввода или секцией.
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().color(theme::TEXT_WEAK));
}

/// Поле ввода на всю ширину колонки.
pub fn text_field(ui: &mut Ui, buf: &mut String, hint: &str) {
    ui.add(
        egui::TextEdit::singleline(buf)
            .hint_text(hint)
            .desired_width(ui.available_width()),
    );
}

/// Поле ввода пароля на всю ширину колонки. `masked` — скрывать
/// ввод (показ переключается на экране авторизации).
pub fn password_field(ui: &mut Ui, buf: &mut String, hint: &str, masked: bool) {
    ui.add(
        egui::TextEdit::singleline(buf)
            .hint_text(hint)
            .password(masked)
            .desired_width(ui.available_width()),
    );
}

/// Главная кнопка с акцентным фоном.
pub fn primary_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(text)
            .fill(theme::ACCENT)
            .min_size(egui::vec2(ACTION_BUTTON_WIDTH, 0.0))
            .corner_radius(CornerRadius::same(8)),
    )
}

/// Главная кнопка на всю ширину колонки.
pub fn full_width_primary_button(ui: &mut Ui, text: &str) -> egui::Response {
    let width = ui.available_width();
    ui.add(
        egui::Button::new(text)
            .fill(theme::ACCENT)
            .min_size(egui::vec2(width, 0.0))
            .corner_radius(CornerRadius::same(8)),
    )
}

/// Кнопка разрушающего действия.
pub fn danger_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(text)
            .fill(theme::DANGER)
            .min_size(egui::vec2(ACTION_BUTTON_WIDTH, 0.0))
            .corner_radius(CornerRadius::same(8)),
    )
}

/// Код комнаты: моноширинный шрифт на фоне карточки.
pub fn code_chip(ui: &mut Ui, code: &str) {
    egui::Frame::new()
        .fill(theme::CARD)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(code).monospace().strong());
        });
}

/// Точка-индикатор рядом с именем: зелёная, когда участник говорит.
pub fn speaking_dot(ui: &mut Ui, speaking: bool) {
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
pub fn status_area(ui: &mut Ui, snapshot: &ClientSnapshot) {
    if let Some(error) = &snapshot.error {
        ui.add_space(14.0);
        ui.colored_label(theme::ERROR, error.as_str());
    }
    if !snapshot.status.is_empty() {
        ui.add_space(8.0);
        ui.weak(&snapshot.status);
    }
}
