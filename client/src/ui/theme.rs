//! Визуальная тема клиента: палитра в духе Discord и отступы.
//!
//! Все цвета и размеры собраны здесь, чтобы экраны не дублировали
//! значения и оформление можно было менять в одном месте. Палитра
//! повторяет тёмную схему Discord: тёмная панель серверов, панель
//! каналов, основной область и акцентный цвет.

use eframe::egui;
use eframe::egui::style::WidgetVisuals;
use eframe::egui::{Color32, CornerRadius, CursorIcon, Margin, Stroke};

/// Панель серверов (левая полоса): самый тёмный слой.
pub const RAIL_BG: Color32 = Color32::from_rgb(30, 31, 34);
/// Панели каналов и участников: средний тёмный слой.
pub const SIDEBAR_BG: Color32 = Color32::from_rgb(43, 45, 49);
/// Основная область и фон окна.
pub const BG: Color32 = Color32::from_rgb(49, 51, 56);
/// Фон карточек-секций.
pub const CARD: Color32 = SIDEBAR_BG;
/// Фон полей ввода.
pub const INPUT_BG: Color32 = Color32::from_rgb(56, 58, 64);
/// Фон строк списка при наведении.
pub const HOVER_BG: Color32 = Color32::from_rgb(60, 62, 69);
/// Фон выбранной строки списка.
pub const SELECTED_BG: Color32 = Color32::from_rgb(64, 66, 73);
/// Фон иконки сервера в полосе (покой).
pub const RAIL_ICON_BG: Color32 = Color32::from_rgb(41, 42, 45);
/// Акцент: главная кнопка, выделение, рамка сфокусированного поля.
pub const ACCENT: Color32 = Color32::from_rgb(88, 101, 242);
/// Фон кнопок в покое.
pub const BUTTON_BG: Color32 = Color32::from_rgb(67, 69, 73);
/// Фон кнопок при наведении.
pub const BUTTON_HOVER_BG: Color32 = Color32::from_rgb(82, 84, 89);
/// Фон кнопок при нажатии.
pub const BUTTON_ACTIVE_BG: Color32 = Color32::from_rgb(54, 56, 60);
/// Основной текст.
pub const TEXT: Color32 = Color32::from_rgb(219, 222, 225);
/// Вторичный текст: подписи, подсказки, статусы.
pub const TEXT_WEAK: Color32 = Color32::from_rgb(148, 155, 164);
/// Предупреждение (например, нет соединения с сервером).
pub const WARN: Color32 = Color32::from_rgb(250, 166, 26);
/// Ошибка.
pub const ERROR: Color32 = Color32::from_rgb(237, 66, 69);
/// Кнопка разрушающего действия («Покинуть комнату»).
pub const DANGER: Color32 = Color32::from_rgb(218, 55, 60);
/// Индикатор «говорит» рядом с именем участника.
pub const SPEAKING: Color32 = Color32::from_rgb(35, 165, 89);
/// Точка-индикатор для участника, который не говорит.
pub const IDLE_DOT: Color32 = Color32::from_rgb(110, 116, 128);
/// Неделимая линия для разделителей.
pub const LINE_COLOR: Color32 = Color32::from_gray(58);

/// Палитра имён авторов в переписке: цвет детерминирован идентификатором
/// пользователя (один и тот же автор всегда одного цвета).
pub const NAME_COLORS: [Color32; 6] = [
    Color32::from_rgb(88, 101, 242),
    Color32::from_rgb(35, 165, 89),
    Color32::from_rgb(250, 166, 26),
    Color32::from_rgb(235, 69, 158),
    Color32::from_rgb(237, 66, 69),
    Color32::from_rgb(113, 137, 218),
];

/// Цвет имени и аватара пользователя по идентификатору.
pub fn name_color(user_id: u64) -> Color32 {
    NAME_COLORS[(user_id % NAME_COLORS.len() as u64) as usize]
}

/// Применить тему к контексту egui: цвета, отступы и размеры шрифтов.
pub fn apply(ctx: &egui::Context) {
    ctx.set_visuals(visuals());
    ctx.all_styles_mut(style);
}

fn visuals() -> egui::Visuals {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG;
    visuals.panel_fill = BG;
    visuals.window_stroke = Stroke::NONE;
    visuals.extreme_bg_color = INPUT_BG;
    visuals.text_edit_bg_color = Some(INPUT_BG);
    visuals.faint_bg_color = CARD;
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = WARN;
    visuals.error_fg_color = ERROR;
    visuals.weak_text_color = Some(TEXT_WEAK);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.interact_cursor = Some(CursorIcon::PointingHand);

    // Неинтерактивные элементы: текст основной яркости, разделители — деликатные.
    visuals.widgets.noninteractive = WidgetVisuals {
        bg_fill: BG,
        weak_bg_fill: BG,
        bg_stroke: Stroke::new(1.0, LINE_COLOR),
        fg_stroke: Stroke::new(1.0, TEXT),
        corner_radius: CornerRadius::same(6),
        expansion: 0.0,
    };
    // Кнопки: серый в покое, светлее при наведении, темнее при нажатии.
    visuals.widgets.inactive = button_visuals(BUTTON_BG, TEXT);
    visuals.widgets.hovered = button_visuals(BUTTON_HOVER_BG, Color32::WHITE);
    visuals.widgets.active = button_visuals(BUTTON_ACTIVE_BG, TEXT);
    visuals
}

fn button_visuals(bg: Color32, text: Color32) -> WidgetVisuals {
    WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: bg,
        bg_stroke: Stroke::NONE,
        fg_stroke: Stroke::new(1.0, text),
        corner_radius: CornerRadius::same(8),
        expansion: 0.0,
    }
}

fn style(style: &mut egui::Style) {
    // Чуть больше воздуха между виджетами, чем по умолчанию.
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.button_padding = egui::vec2(14.0, 6.0);
    style.spacing.interact_size = egui::vec2(40.0, 24.0);
    // Основной текст и заголовки чуть крупнее дефолтных.
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(14.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(14.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(20.0, egui::FontFamily::Proportional),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_color_is_deterministic_and_differs() {
        // Один пользователь всегда одного цвета; разные идентификаторы
        // из палитры берутся по модулю (соседние id могут совпадать —
        // палитра мала, проверяем только диапазон).
        assert_eq!(name_color(42), name_color(42));
        for id in [0, 1, 7, 42, 1_000_000] {
            assert!(NAME_COLORS.contains(&name_color(id)));
        }
        // Соседние идентификаторы попадают в разные цвета палитры.
        assert_ne!(name_color(0), name_color(1));
    }
}
