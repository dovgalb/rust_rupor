//! Общие элементы экранов: колонка, карточки, поля, кнопки, аватары
//! и иконки.
//!
//! Раскладка: центрированная колонка фиксированной ширины на экранах
//! входа; основной экран рисует панели сам (полоса серверов, панель
//! каналов). Цвета и отступы берутся из [`super::theme`].

use eframe::egui::{self, CornerRadius, Margin, RichText, Ui};

use crate::infrastructure::state::ClientSnapshot;
use crate::ui::theme;

/// Ширина центральной колонки (экран входа).
pub const COLUMN_WIDTH: f32 = 420.0;
/// Внутренний отступ карточек-секций.
pub const CARD_PADDING: i8 = 18;
/// Минимальная ширина кнопок действий («Войти», «Покинуть комнату»).
pub const ACTION_BUTTON_WIDTH: f32 = 150.0;
/// Размер области индикатора «говорит».
pub const SPEAKING_DOT_SIZE: f32 = 14.0;
/// Размер иконки-кнопки (настройки, выход, действия комнаты).
pub const ICON_BUTTON_SIZE: f32 = 28.0;
/// Размер аватара в панели пользователя.
pub const PANEL_AVATAR_SIZE: f32 = 36.0;
/// Высота панели пользователя (фиксированная строка с аватаром).
pub const USER_PANEL_HEIGHT: f32 = 52.0;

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

/// Аватар: круг пользователя инициалом имени, цвет — по идентификатору
/// ([`theme::name_color`], детерминированно).
pub fn avatar(ui: &mut Ui, username: &str, user_id: u64, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let color = theme::name_color(user_id);
    ui.painter().circle_filled(rect.center(), size / 2.0, color);
    let initial = initial_of(username);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(size * 0.5),
        egui::Color32::WHITE,
    );
}

/// Иконка-кнопка: квадратная кнопка с нарисованным значком и подсказкой.
/// `draw` рисует значок поверх фона кнопки.
pub fn icon_button(
    ui: &mut Ui,
    tooltip: &str,
    size: f32,
    draw: impl FnOnce(&egui::Painter, egui::Rect),
) -> egui::Response {
    let response = ui.add(
        egui::Button::new("")
            .fill(theme::BUTTON_BG)
            .min_size(egui::vec2(size, size))
            .corner_radius(CornerRadius::same(6)),
    );
    draw(ui.painter(), response.rect);
    response.on_hover_text(tooltip)
}

/// Кнопка «Настройки» (значок: ползунки).
pub fn settings_button(ui: &mut Ui) -> egui::Response {
    icon_button(ui, "Настройки", ICON_BUTTON_SIZE, paint_settings_icon)
}

/// Кнопка «Выйти» (значок: выход из двери).
pub fn logout_button(ui: &mut Ui) -> egui::Response {
    icon_button(
        ui,
        "Выйти из аккаунта",
        ICON_BUTTON_SIZE,
        |painter, rect| paint_logout_icon(painter, rect, theme::TEXT),
    )
}

/// Кнопка выхода с сервера (разрушающее действие, значок выхода).
pub fn guild_leave_button(ui: &mut Ui) -> egui::Response {
    let response = ui.add(
        egui::Button::new("")
            .fill(theme::DANGER)
            .min_size(egui::vec2(ICON_BUTTON_SIZE, ICON_BUTTON_SIZE))
            .corner_radius(CornerRadius::same(6)),
    );
    paint_logout_icon(ui.painter(), response.rect, egui::Color32::WHITE);
    response.on_hover_text("Покинуть сервер")
}

/// Иконка сервера в полосе: скруглённый квадрат с инициалом; выбранный
/// сервер подсвечен акцентом и пиллю слева. Возвращает, был ли клик.
pub fn guild_icon(ui: &mut Ui, name: &str, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::click());
    let bg = if selected {
        theme::ACCENT
    } else if response.hovered() {
        theme::HOVER_BG
    } else {
        theme::RAIL_ICON_BG
    };
    ui.painter().rect_filled(rect, CornerRadius::same(16), bg);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial_of(name),
        egui::FontId::proportional(18.0),
        egui::Color32::WHITE,
    );
    if selected {
        // Пилль-индикатор выбранного сервера (Discord): слева от иконки.
        let pill = egui::Rect::from_min_size(
            egui::pos2(rect.min.x - 8.0, rect.center().y - 14.0),
            egui::vec2(4.0, 28.0),
        );
        ui.painter()
            .rect_filled(pill, CornerRadius::same(2), theme::TEXT);
    }
    response.clicked()
}

/// Первая буква имени (заглавная) для аватара и иконки сервера.
fn initial_of(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".into())
}

/// Значок настроек: три ползунка.
pub fn paint_settings_icon(painter: &egui::Painter, rect: egui::Rect) {
    let stroke = egui::Stroke::new(1.5, theme::TEXT);
    let left = rect.min.x + 6.0;
    let right = rect.max.x - 6.0;
    for (index, knob) in [0.3f32, 0.7, 0.45].into_iter().enumerate() {
        let y = rect.min.y + 8.0 + index as f32 * 6.0;
        painter.line_segment([egui::pos2(left, y), egui::pos2(right, y)], stroke);
        let knob_x = left + (right - left) * knob;
        painter.circle_filled(egui::pos2(knob_x, y), 2.5, theme::TEXT);
    }
}

/// Значок выхода: дверь и стрелка наружу.
pub fn paint_logout_icon(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.5, color);
    // Дверной проём (скобка слева).
    let top = rect.min.y + 7.0;
    let bottom = rect.max.y - 7.0;
    let door_x = rect.min.x + 8.0;
    painter.line_segment(
        [egui::pos2(door_x, top), egui::pos2(door_x, bottom)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(door_x, top), egui::pos2(door_x + 7.0, top)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(door_x, bottom), egui::pos2(door_x + 7.0, bottom)],
        stroke,
    );
    // Стрелка наружу.
    let arrow_y = rect.center().y;
    painter.line_segment(
        [
            egui::pos2(rect.center().x - 2.0, arrow_y),
            egui::pos2(rect.max.x - 6.0, arrow_y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(rect.max.x - 10.0, arrow_y - 4.0),
            egui::pos2(rect.max.x - 6.0, arrow_y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(rect.max.x - 10.0, arrow_y + 4.0),
            egui::pos2(rect.max.x - 6.0, arrow_y),
        ],
        stroke,
    );
}

/// Значок карандаша (переименование): диагональная линия.
pub fn paint_pencil_icon(painter: &egui::Painter, rect: egui::Rect) {
    let stroke = egui::Stroke::new(1.5, theme::TEXT);
    painter.line_segment(
        [
            egui::pos2(rect.min.x + 8.0, rect.max.y - 8.0),
            egui::pos2(rect.max.x - 8.0, rect.min.y + 8.0),
        ],
        stroke,
    );
}

/// Значок корзины (удаление): корпус и крышка.
pub fn paint_trash_icon(painter: &egui::Painter, rect: egui::Rect) {
    let stroke = egui::Stroke::new(1.5, egui::Color32::WHITE);
    let left = rect.min.x + 8.0;
    let right = rect.max.x - 8.0;
    let top = rect.min.y + 9.0;
    let bottom = rect.max.y - 7.0;
    // Крышка.
    painter.line_segment([egui::pos2(left, top), egui::pos2(right, top)], stroke);
    painter.line_segment(
        [
            egui::pos2(rect.center().x - 4.0, top - 3.0),
            egui::pos2(rect.center().x + 4.0, top - 3.0),
        ],
        stroke,
    );
    // Корпус.
    painter.line_segment(
        [egui::pos2(left + 1.0, top), egui::pos2(left + 2.5, bottom)],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(right - 1.0, top),
            egui::pos2(right - 2.5, bottom),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(left + 2.5, bottom),
            egui::pos2(right - 2.5, bottom),
        ],
        stroke,
    );
}
