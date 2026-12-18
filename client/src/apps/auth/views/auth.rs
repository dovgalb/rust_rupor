//! Экран авторизации: отдельные режимы «Вход» и «Регистрация».
//!
//! Представление рисует экран и формирует намерение пользователя
//! ([`UiCommand::Connect`]); отправку в сетевой поток выполняет
//! оболочка. Поля формы живут внутри представления: пароль остаётся
//! в UI-потоке и в разделяемое состояние не попадает, а после отправки
//! формы секреты очищаются.
//!
//! Удобства формы: подтверждение пароля при регистрации, показ и
//! скрытие пароля, подсказки по правилам (лимиты продублированы с
//! сервером), отправка по Enter, состояние ожидания и защита от
//! повторного нажатия. Флаг «Запомнить пароль» сохраняет учётные
//! данные для автовхода на этом компьютере; сохранённые адрес и имя
//! пользователя предзаполняют форму (пароль — никогда).

use eframe::egui::{Context, Key, RichText, TextureHandle, TextureOptions, Ui, Vec2};

use crate::apps::auth::models::SavedCredentials;
use crate::infrastructure::state::{ClientSnapshot, UiCommand};
use crate::ui::theme;
use crate::ui::widgets::{
    caption, card, column, full_width_primary_button, password_field, status_area, text_field,
};

/// Адрес сервера по умолчанию — публичный сервер проекта на VPS.
/// Соединение идёт по `ws://`, пока не настроен обратный прокси
/// с TLS; внешний адрес подключается как `wss://` с проверкой
/// сертификата (см. `RUN_CLIENT.md`). Адрес можно изменить в форме.
const DEFAULT_SERVER: &str = "ws://109.248.168.81:8080/ws";

/// Режим формы: вход по существующему аккаунту или регистрация.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    Login,
    Register,
}

pub struct AuthView {
    // Поля pub(crate): юнит-тесты формы внутри крейта заполняют
    // их напрямую без эмуляции кликов по полям.
    pub(crate) server: String,
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) password_confirm: String,
    pub(crate) mode: AuthMode,
    pub(crate) show_password: bool,
    /// «Запомнить пароль»: сохранить учётные данные для автовхода
    /// (файл в каталоге конфигурации пользователя).
    pub(crate) remember: bool,
    /// Ошибка локальной проверки формы (до отправки).
    pub(crate) form_error: Option<String>,
    /// Текстура логотипа: грузится при первой отрисовке и живёт
    /// вместе с представлением.
    logo: Option<TextureHandle>,
}

impl AuthView {
    /// Пустая форма: режим входа, «Запомнить пароль» включён.
    pub fn new() -> Self {
        Self::with_account(None)
    }

    /// Форма с предзаполнением из сохранённых учётных данных: адрес
    /// сервера и имя пользователя подставлены, пароль — нет (секрет
    /// не попадает в UI до явного ввода; автовход выполняет сетевой
    /// поток по файлу).
    pub fn with_account(saved: Option<&SavedCredentials>) -> Self {
        let (server, username) = match saved {
            Some(creds) => (creds.server.clone(), creds.username.clone()),
            None => (DEFAULT_SERVER.into(), String::new()),
        };
        Self {
            server,
            username,
            password: String::new(),
            password_confirm: String::new(),
            mode: AuthMode::Login,
            show_password: false,
            remember: true,
            form_error: None,
            logo: None,
        }
    }

    /// Текстура логотипа: пиксели декодируются один раз на процесс
    /// (см. [`crate::ui::logo`]), текстура egui грузится один раз
    /// на экземпляр представления.
    fn logo_texture(&mut self, ctx: &Context) -> Option<TextureHandle> {
        if self.logo.is_none() {
            self.logo = crate::ui::logo::color_image()
                .map(|img| ctx.load_texture("rupor-logo", img, TextureOptions::LINEAR));
        }
        self.logo.clone()
    }

    /// Нарисовать экран и вернуть намерение пользователя, если оно
    /// сформировано (нажата кнопка или Enter при действующей форме).
    pub fn draw(&mut self, ui: &mut Ui, snapshot: &ClientSnapshot) -> Option<UiCommand> {
        let mut intent = None;
        column(ui, |ui| {
            ui.add_space(48.0);
            if let Some(logo) = self.logo_texture(ui.ctx()) {
                ui.add_space(8.0);
                ui.image((logo.id(), Vec2::splat(72.0)));
                ui.add_space(12.0);
            }
            ui.label(RichText::new("Rupor").size(30.0).strong());
            ui.add_space(2.0);
            ui.label(RichText::new("голосовые комнаты и чаты сообществ").color(theme::TEXT_WEAK));
            ui.add_space(32.0);

            card(ui, |ui| {
                self.draw_mode_tabs(ui);
                ui.add_space(14.0);

                caption(ui, "СЕРВЕР");
                text_field(ui, &mut self.server, "ws://host:port или wss://host:port");
                ui.add_space(12.0);

                caption(ui, "ИМЯ ПОЛЬЗОВАТЕЛЯ");
                text_field(ui, &mut self.username, "3–32 символа");
                ui.add_space(12.0);

                caption(ui, "ПАРОЛЬ");
                password_field(
                    ui,
                    &mut self.password,
                    "от 8 до 128 символов",
                    !self.show_password,
                );
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.show_password, "Показать пароль");
                });
                if self.mode == AuthMode::Register {
                    ui.add_space(12.0);
                    caption(ui, "ПОДТВЕРЖДЕНИЕ ПАРОЛЯ");
                    password_field(
                        ui,
                        &mut self.password_confirm,
                        "повторите пароль",
                        !self.show_password,
                    );
                }
                ui.add_space(8.0);
                ui.checkbox(&mut self.remember, "Запомнить пароль");
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Пароль сохранится в файле на этом компьютере (автовход при следующем запуске)")
                        .small()
                        .color(theme::TEXT_WEAK),
                );
                ui.add_space(14.0);

                if let Some(error) = &self.form_error {
                    ui.colored_label(theme::ERROR, error.as_str());
                    ui.add_space(8.0);
                }

                // Отправка по клику или Enter. За один кадр — одна
                // отправка: сфокусированная кнопка активируется Enter'ом
                // самим egui, поэтому оба источника объединяются в одно
                // намерение. Повторное нажатие заблокировано состоянием
                // ожидания (`connecting`).
                let enter_pressed = ui.input(|i| i.key_pressed(Key::Enter));
                let label = if snapshot.connecting {
                    "Подключение..."
                } else if self.mode == AuthMode::Login {
                    "Войти"
                } else {
                    "Зарегистрироваться"
                };
                let clicked = ui
                    .add_enabled_ui(!snapshot.connecting, |ui| {
                        full_width_primary_button(ui, label).clicked()
                    })
                    .inner;
                if (enter_pressed || clicked) && !snapshot.connecting {
                    intent = self.submit();
                }
            });

            status_area(ui, snapshot);
        });
        intent
    }

    /// Вкладки режимов «Вход» / «Регистрация».
    fn draw_mode_tabs(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.mode == AuthMode::Login, "Вход")
                .clicked()
            {
                self.set_mode(AuthMode::Login);
            }
            if ui
                .selectable_label(self.mode == AuthMode::Register, "Регистрация")
                .clicked()
            {
                self.set_mode(AuthMode::Register);
            }
        });
    }

    /// Переключить режим: ошибка формы и подтверждение пароля
    /// относятся к предыдущему режиму.
    fn set_mode(&mut self, mode: AuthMode) {
        if self.mode != mode {
            self.mode = mode;
            self.form_error = None;
            if mode == AuthMode::Login {
                self.password_confirm.clear();
            }
        }
    }

    /// Проверить форму и сформировать намерение подключения.
    /// Недействительная форма — ошибка без отправки (ограничения
    /// продублированы с сервером для удобства). Секреты очищаются
    /// после успешной отправки: пароль не остаётся в форме и не
    /// отправляется повторно случайным нажатием.
    fn submit(&mut self) -> Option<UiCommand> {
        if self.server.trim().is_empty() {
            self.form_error = Some("Укажите адрес сервера".into());
            return None;
        }
        if let Err(error) = protocol::validate_username(&self.username) {
            self.form_error = Some(form_error_text(error).into());
            return None;
        }
        if let Err(error) = protocol::validate_password(&self.password) {
            self.form_error = Some(form_error_text(error).into());
            return None;
        }
        if self.mode == AuthMode::Register && self.password != self.password_confirm {
            self.form_error = Some("Пароли не совпадают".into());
            return None;
        }

        self.form_error = None;
        let password = self.password.clone();
        self.password.clear();
        self.password_confirm.clear();
        Some(UiCommand::Connect {
            server: self.server.trim().into(),
            username: self.username.clone(),
            password,
            register: self.mode == AuthMode::Register,
            remember: self.remember,
        })
    }
}

/// Текст ошибки локальной проверки формы (тот же смысл, что у кодов
/// сервера, но для формы до отправки).
fn form_error_text(error: protocol::ErrorCode) -> &'static str {
    match error {
        protocol::ErrorCode::InvalidUsername => {
            "Имя пользователя: 3–32 символа без управляющих символов"
        }
        protocol::ErrorCode::InvalidPassword => "Пароль: от 8 до 128 символов",
        _ => "Некорректные данные формы",
    }
}

impl Default for AuthView {
    fn default() -> Self {
        Self::new()
    }
}
