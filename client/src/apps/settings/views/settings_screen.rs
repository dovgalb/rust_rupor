//! Экран настроек: разделы «Учётная запись» и «Голос и звук».
//!
//! Открыт рядом с профилем и доступен как до подключения к голосу,
//! так и во время звонка: применение выбора перестраивает потоки без
//! выхода из комнаты (этап 09). Отмена и закрытие окна останавливают
//! локальные проверки и возвращают действующие значения; звонок и
//! mute не затрагиваются.
//!
//! Уровни и состояния проверок рисуются живыми: пока окно открыто,
//! кадр запрошивается каждую отрисовку.

use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};

use crate::apps::audio::devices::{ActiveDevice, DeviceChoice, DeviceInfo};
use crate::apps::audio::levels::{GAIN_MAX_PERCENT, GAIN_MIN_PERCENT};
use crate::apps::audio::AudioService;
use crate::apps::settings::models::AudioSettings;
use crate::apps::settings::services::SettingsService;
use crate::infrastructure::state::{ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::{caption, password_field, primary_button};

/// Максимальный пиковый уровень микрофона (граница i16): знаменатель
/// индикатора.
const LEVEL_MAX: u32 = 32_768;
/// Подпись системного варианта в списках устройств.
const SYSTEM_LABEL: &str = "Системное по умолчанию";
/// Максимальная длина отображаемого имени устройства (символов):
/// длинные названия обрезаются, чтобы список не растягивал окно.
const MAX_DISPLAY_NAME_CHARS: usize = 40;

/// Раздел экрана настроек.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    /// Имя пользователя, смена пароля, выход.
    #[default]
    Account,
    /// Выбор устройств, уровни, локальные проверки.
    Voice,
}

/// Экран настроек (окно поверх основного). Состояние черновика —
/// отдельное от действующих значений аудиосервиса: «Применить»
/// переносит черновик в сервис, «Отмена» возвращает действующие.
pub struct SettingsScreen {
    open: bool,
    section: SettingsSection,
    audio: Arc<dyn AudioService>,
    service: Arc<SettingsService>,
    /// Черновик раздела «Голос и звук» (до применения).
    draft: AudioSettings,
    /// Списки устройств (обновляются при открытии и кнопкой).
    inputs: Vec<DeviceInfo>,
    outputs: Vec<DeviceInfo>,
    /// Ошибка: применение, списки устройств или локальная проверка.
    error: Option<String>,
    /// Пояснение после применения: настройки не сохранены.
    save_warning: Option<String>,
    /// Раздел «Учётная запись»: форма смены пароля.
    password_current: String,
    password_new: String,
    password_confirm: String,
    account_error: Option<String>,
}

impl SettingsScreen {
    pub fn new(audio: Arc<dyn AudioService>, service: Arc<SettingsService>) -> Self {
        Self {
            open: false,
            section: SettingsSection::default(),
            audio,
            service,
            draft: AudioSettings::defaults(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            error: None,
            save_warning: None,
            password_current: String::new(),
            password_new: String::new(),
            password_confirm: String::new(),
            account_error: None,
        }
    }

    /// Открыть экран: черновик — действующие значения, списки
    /// устройств свежие, сообщения очищены.
    pub fn open(&mut self) {
        self.open = true;
        self.section = SettingsSection::default();
        self.error = None;
        self.save_warning = None;
        self.clear_password_form();
        self.refresh_lists();
        self.draft = self.service.current();
    }

    /// Открыт ли экран.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Закрыть с отменой: локальные проверки остановлены, черновик —
    /// действующие значения. Вызывается оболочкой при выходе из
    /// аккаунта или смене пароля (экран входа).
    pub fn cancel_close(&mut self) {
        self.finish_cancel();
    }

    /// Нарисовать окно настроек и вернуть намерения пользователя
    /// (смена пароля, выход).
    pub fn draw(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) -> Vec<UiCommand> {
        let mut intents = Vec::new();
        // Состояние окна — локальной копией: `open` виджета не
        // конфликтует с borrow'ом тела под отрисовку.
        let mut open = self.open;
        egui::Window::new("Настройки")
            .open(&mut open)
            .collapsible(false)
            .default_width(520.0)
            .default_height(540.0)
            .show(ui, |ui| self.draw_body(ui, snapshot, &mut intents));
        if !open {
            // Пользователь закрыл окно (крестик): отмена — локальные
            // проверки остановлены, черновик возвращён к действующим.
            self.finish_cancel();
        }
        intents
    }

    fn draw_body(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot, intents: &mut Vec<UiCommand>) {
        // Пока окно открыто, кадры запросятся непрерывно: индикатор
        // уровня и флаги проверок обновляются живыми.
        ui.ctx().request_repaint();

        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.section == SettingsSection::Account, "Учётная запись")
                .clicked()
            {
                self.section = SettingsSection::Account;
            }
            if ui
                .selectable_label(self.section == SettingsSection::Voice, "Голос и звук")
                .clicked()
            {
                self.section = SettingsSection::Voice;
            }
        });
        ui.add_space(6.0);
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| match self.section {
                SettingsSection::Account => self.draw_account(ui, snapshot, intents),
                SettingsSection::Voice => self.draw_voice(ui, snapshot),
            });
    }

    /// Раздел «Учётная запись»: имя, смена пароля, выход.
    fn draw_account(
        &mut self,
        ui: &mut Ui,
        snapshot: &ClientSnapshot,
        intents: &mut Vec<UiCommand>,
    ) {
        let username = snapshot
            .identity
            .as_ref()
            .map(|id| id.username.as_str())
            .unwrap_or("?");
        ui.label(RichText::new(format!("Имя пользователя: {username}")).strong());

        ui.add_space(12.0);
        caption(ui, "СМЕНА ПАРОЛЯ");
        ui.add_space(2.0);
        password_field(ui, &mut self.password_current, "Текущий пароль", true);
        password_field(
            ui,
            &mut self.password_new,
            "Новый пароль (от 8 символов)",
            true,
        );
        password_field(
            ui,
            &mut self.password_confirm,
            "Повторите новый пароль",
            true,
        );
        if let Some(error) = &self.account_error {
            ui.colored_label(theme::ERROR, error.as_str());
        }
        ui.add_space(4.0);
        if primary_button(ui, "Сменить пароль").clicked() {
            self.submit_password_change(intents);
        }
        ui.label(
            RichText::new("После смены пароля все сессии отозваны: потребуется повторный вход.")
                .small()
                .color(theme::TEXT_WEAK),
        );

        ui.add_space(14.0);
        ui.separator();
        ui.add_space(6.0);
        if ui.button("Выйти из аккаунта").clicked() {
            intents.push(UiCommand::Logout);
        }
    }

    /// Отправка формы смены пароля: локальная проверка и намерение в
    /// сетевой поток. Секреты очищаются после отправки.
    fn submit_password_change(&mut self, intents: &mut Vec<UiCommand>) {
        self.account_error = None;
        if self.password_current.is_empty()
            || self.password_new.is_empty()
            || self.password_confirm.is_empty()
        {
            self.account_error = Some("Заполните все поля пароля".into());
            return;
        }
        if self.password_new != self.password_confirm {
            self.account_error = Some("Пароли не совпадают".into());
            return;
        }
        intents.push(UiCommand::ChangePassword {
            current_password: std::mem::take(&mut self.password_current),
            new_password: std::mem::take(&mut self.password_new),
        });
        self.password_confirm.clear();
    }

    /// Раздел «Голос и звук»: устройства, уровни, проверки, действия.
    fn draw_voice(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) {
        // Предупреждения о живом состоянии аудиосервиса.
        if self.audio.is_capture_lost() {
            ui.colored_label(
                theme::WARN,
                "Выбранный микрофон потерян: передача остановлена. \
                 Выберите устройство и нажмите «Применить».",
            );
        }
        if self.audio.is_output_lost() {
            ui.colored_label(
                theme::WARN,
                "Устройство вывода потеряно: воспроизведение остановлено. \
                 Выберите устройства и нажмите «Применить».",
            );
        }
        if let Some(warning) = self.service.startup_warning() {
            ui.colored_label(theme::WARN, warning);
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::ERROR, error.as_str());
        }
        if let Some(warning) = &self.save_warning {
            ui.colored_label(theme::WARN, warning.as_str());
        }

        ui.add_space(6.0);
        caption(ui, "УСТРОЙСТВА");
        let active = self.audio.active_devices();
        draw_device_combo(ui, "Микрофон", &self.inputs, &mut self.draft.input);
        draw_active_line(ui, "Микрофон", active.input.as_ref());
        draw_device_combo(ui, "Динамики", &self.outputs, &mut self.draft.output);
        draw_active_line(ui, "Динамики", active.output.as_ref());
        if ui.button("Обновить список").clicked() {
            self.refresh_lists();
        }

        ui.add_space(6.0);
        caption(ui, "УРОВНИ");
        let level = self.audio.input_level();
        let percent = level.saturating_mul(100) / LEVEL_MAX;
        ui.add(
            egui::ProgressBar::new(level as f32 / LEVEL_MAX as f32)
                .text(format!("Уровень микрофона: {percent}%")),
        );
        ui.add(
            egui::Slider::new(
                &mut self.draft.input_gain_percent,
                GAIN_MIN_PERCENT..=GAIN_MAX_PERCENT,
            )
            .text("Усиление входа, %"),
        );
        ui.add(
            egui::Slider::new(
                &mut self.draft.output_gain_percent,
                GAIN_MIN_PERCENT..=GAIN_MAX_PERCENT,
            )
            .text("Усиление выхода, %"),
        );

        ui.add_space(6.0);
        caption(ui, "ПРОВЕРКИ");
        // Проверка динамиков: работает и во время звонка, и вне его;
        // тон идёт только в вывод и не снимает mute (этап 09).
        if self.audio.speaker_test() {
            ui.horizontal(|ui| {
                if ui.button("Остановить проверку динамиков").clicked() {
                    let _ = self.audio.set_speaker_test(false);
                }
                ui.colored_label(theme::SPEAKING, "Тестовый сигнал идёт в динамики");
            });
        } else if ui.button("Проверить динамики").clicked() {
            self.error = self
                .audio
                .set_speaker_test(true)
                .err()
                .map(|error| format!("Проверка динамиков не запущена: {error}"));
        }
        // Захват вне звонка запрашивается только явным запуском
        // проверки микрофона; во время звонка уровень приходит из сессии.
        if snapshot.call.is_some() {
            ui.label(
                RichText::new("Во время звонка уровень микрофона приходит из сессии.")
                    .small()
                    .color(theme::TEXT_WEAK),
            );
        } else if self.audio.mic_preview_active() {
            if ui.button("Остановить проверку микрофона").clicked() {
                self.audio.stop_mic_preview();
            }
        } else if ui.button("Проверить микрофон").clicked() {
            self.error = self
                .audio
                .start_mic_preview()
                .err()
                .map(|error| format!("Проверка микрофона не запущена: {error}"));
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if primary_button(ui, "Применить").clicked() {
                self.apply_draft();
            }
            if ui.button("Отмена").clicked() {
                // Действующие значения + остановка локальных проверок.
                self.draft = self.service.cancel();
                self.error = None;
                self.save_warning = None;
            }
            if ui.button("Восстановить по умолчанию").clicked() {
                self.draft = self.service.defaults();
            }
        });
        if self.draft != self.service.current() {
            ui.colored_label(theme::WARN, "Есть несохранённые изменения");
        }
    }

    /// Применить черновик: ошибка применения показана, выбор не
    /// изменён; при успехе черновик — действующие значения.
    fn apply_draft(&mut self) {
        let outcome = self.service.apply(&self.draft);
        self.save_warning = outcome.save_warning;
        match outcome.error {
            Some(error) => self.error = Some(error),
            None => {
                self.error = None;
                self.draft = self.service.current();
            }
        }
    }

    /// Обновить списки устройств из аудиосервиса.
    fn refresh_lists(&mut self) {
        let mut error = None;
        match self.audio.input_devices() {
            Ok(inputs) => self.inputs = inputs,
            Err(e) => error = Some(format!("Список микрофонов не получен: {e}")),
        }
        match self.audio.output_devices() {
            Ok(outputs) => self.outputs = outputs,
            Err(e) => error = Some(format!("Список динамиков не получен: {e}")),
        }
        self.error = error;
    }

    /// Общее закрытие с отменой (крестик окна, выход, смена пароля).
    fn finish_cancel(&mut self) {
        self.draft = self.service.cancel();
        self.open = false;
        self.error = None;
        self.save_warning = None;
        self.clear_password_form();
    }

    fn clear_password_form(&mut self) {
        self.password_current.clear();
        self.password_new.clear();
        self.password_confirm.clear();
        self.account_error = None;
    }
}

/// Комбо выбора устройства: системный вариант + список. Выбранный
/// элемент определяется индексом; исчезнувшее устройство показывается
/// недоступным (список предлагает альтернативы).
fn draw_device_combo(ui: &mut Ui, label: &str, devices: &[DeviceInfo], choice: &mut DeviceChoice) {
    let mut index = choice_index(devices, choice);
    let selected_text = match choice {
        DeviceChoice::System => SYSTEM_LABEL.to_string(),
        DeviceChoice::Device(id) => devices
            .iter()
            .find(|device| device.id == *id)
            .map(|device| display_name(&device.name))
            .unwrap_or_else(|| format!("«{id}» — недоступно")),
    };
    egui::ComboBox::from_label(label)
        .selected_text(selected_text)
        .show_ui(ui, |ui| {
            if ui.selectable_value(&mut index, 0, SYSTEM_LABEL).clicked() {
                *choice = DeviceChoice::System;
            }
            for (offset, device) in devices.iter().enumerate() {
                let mut name = display_name(&device.name);
                if device.is_default {
                    name.push_str(" (по умолчанию)");
                }
                if ui.selectable_value(&mut index, offset + 1, &name).clicked() {
                    *choice = DeviceChoice::Device(device.id.clone());
                }
            }
        });
}

/// Строка фактически используемого устройства сессии.
fn draw_active_line(ui: &mut Ui, label: &str, active: Option<&ActiveDevice>) {
    let text = match active {
        Some(device) => format!("{label} в работе: {}", display_name(&device.name)),
        None => format!("{label} в работе: нет (звонок не подключён)"),
    };
    ui.label(RichText::new(text).small().color(theme::TEXT_WEAK));
}

/// Индекс текущего выбора в списке: 0 — системный, i+1 — устройство.
/// Исчезнушее устройство отображается как системный вариант.
fn choice_index(devices: &[DeviceInfo], choice: &DeviceChoice) -> usize {
    match choice {
        DeviceChoice::System => 0,
        DeviceChoice::Device(id) => devices
            .iter()
            .position(|device| device.id == *id)
            .map_or(0, |offset| offset + 1),
    }
}

/// Отображаемое имя: длинные названия обрезаются многоточием (счёт
/// в символах, а не в байтах: Unicode безопасен).
fn display_name(name: &str) -> String {
    if name.chars().count() <= MAX_DISPLAY_NAME_CHARS {
        return name.to_string();
    }
    let truncated: String = name.chars().take(MAX_DISPLAY_NAME_CHARS).collect();
    format!("{truncated}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::settings::repositories::MemorySettingsRepository;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Аудиосервис с длинными названиями устройств и состоянием
    /// локальных проверок (приёмка: отрисовка длинных названий).
    #[derive(Default)]
    struct LongNameAudio {
        speaker_test: AtomicBool,
        preview: AtomicBool,
    }

    impl AudioService for LongNameAudio {
        fn input_devices(
            &self,
        ) -> Result<Vec<DeviceInfo>, crate::apps::audio::streams::AudioError> {
            Ok(vec![DeviceInfo {
                id: "mic-long".into(),
                name: "Очень длинное название микрофонного устройства для проверки переноса".into(),
                is_default: true,
            }])
        }
        fn output_devices(
            &self,
        ) -> Result<Vec<DeviceInfo>, crate::apps::audio::streams::AudioError> {
            Ok(vec![])
        }
        fn selection(&self) -> crate::apps::audio::devices::DeviceSelection {
            Default::default()
        }
        fn active_devices(&self) -> crate::apps::audio::devices::ActiveDevices {
            Default::default()
        }
        fn apply_selection(
            &self,
            _selection: crate::apps::audio::devices::DeviceSelection,
        ) -> Result<(), crate::apps::audio::streams::AudioError> {
            Ok(())
        }
        fn input_level(&self) -> u32 {
            0
        }
        fn input_gain(&self) -> u32 {
            100
        }
        fn set_input_gain(&self, _percent: u32) {}
        fn output_gain(&self) -> u32 {
            100
        }
        fn set_output_gain(&self, _percent: u32) {}
        fn speaker_test(&self) -> bool {
            self.speaker_test.load(Ordering::Relaxed)
        }
        fn set_speaker_test(
            &self,
            on: bool,
        ) -> Result<(), crate::apps::audio::streams::AudioError> {
            self.speaker_test.store(on, Ordering::Relaxed);
            Ok(())
        }
        fn mic_preview_active(&self) -> bool {
            self.preview.load(Ordering::Relaxed)
        }
        fn start_mic_preview(&self) -> Result<(), crate::apps::audio::streams::AudioError> {
            self.preview.store(true, Ordering::Relaxed);
            Ok(())
        }
        fn stop_mic_preview(&self) {
            self.preview.store(false, Ordering::Relaxed);
        }
        fn is_capture_lost(&self) -> bool {
            false
        }
        fn is_output_lost(&self) -> bool {
            false
        }
    }

    fn window_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(720.0, 640.0),
            )),
            ..Default::default()
        }
    }

    fn test_screen(audio: Arc<LongNameAudio>) -> SettingsScreen {
        let audio_boxed: Arc<dyn AudioService> = audio;
        let service = Arc::new(SettingsService::new(
            audio_boxed.clone(),
            Arc::new(MemorySettingsRepository::new()),
        ));
        SettingsScreen::new(audio_boxed, service)
    }

    /// Отрисовка без окна: экран не паникует и что-то рисует.
    #[test]
    fn renders_voice_section_with_long_device_names() {
        let ctx = egui::Context::default();
        let mut screen = test_screen(Arc::new(LongNameAudio::default()));
        screen.open();
        screen.section = SettingsSection::Voice;
        let snapshot = ClientSnapshot::default();
        let output = ctx.run_ui(window_input(), |ui| {
            screen.draw(ui, &snapshot);
        });
        assert!(!output.shapes.is_empty(), "раздел пуст");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn renders_account_section() {
        let ctx = egui::Context::default();
        let mut screen = test_screen(Arc::new(LongNameAudio::default()));
        screen.open();
        let snapshot = ClientSnapshot {
            identity: Some(crate::infrastructure::state::Identity {
                user_id: 1,
                username: "anya".into(),
            }),
            ..Default::default()
        };
        let output = ctx.run_ui(window_input(), |ui| {
            screen.draw(ui, &snapshot);
        });
        assert!(!output.shapes.is_empty(), "раздел пуст");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn cancel_close_stops_local_checks() {
        let audio = Arc::new(LongNameAudio::default());
        audio.set_speaker_test(true).unwrap();
        audio.start_mic_preview().expect("проверка");
        let mut screen = test_screen(audio.clone());
        screen.open();
        screen.cancel_close();
        assert!(!screen.is_open());
        assert!(!audio.speaker_test());
        assert!(!audio.mic_preview_active());
    }

    #[test]
    fn display_name_truncates_long_names() {
        assert_eq!(display_name("Колонки"), "Колонки");
        let long = "а".repeat(MAX_DISPLAY_NAME_CHARS + 25);
        let displayed = display_name(&long);
        assert_eq!(displayed.chars().count(), MAX_DISPLAY_NAME_CHARS + 1);
        assert!(displayed.ends_with('…'));
        // Обрезка считается в символах: многобайтные символы не рвутся.
        let unicode = "я".repeat(MAX_DISPLAY_NAME_CHARS + 5);
        assert_eq!(
            display_name(&unicode).chars().count(),
            MAX_DISPLAY_NAME_CHARS + 1
        );
    }

    #[test]
    fn choice_index_maps_system_and_devices() {
        let devices = vec![
            DeviceInfo {
                id: "a".into(),
                name: "A".into(),
                is_default: true,
            },
            DeviceInfo {
                id: "b".into(),
                name: "B".into(),
                is_default: false,
            },
        ];
        assert_eq!(choice_index(&devices, &DeviceChoice::System), 0);
        assert_eq!(choice_index(&devices, &DeviceChoice::Device("a".into())), 1);
        assert_eq!(choice_index(&devices, &DeviceChoice::Device("b".into())), 2);
        // Исчезнувшее устройство: индекс системного варианта.
        assert_eq!(
            choice_index(&devices, &DeviceChoice::Device("gone".into())),
            0
        );
    }
}
