//! Логотип Rupor: декодирование PNG, вшитого на этапе компиляции
//! (`packaging/branding/icon-512.png`), — текстура egui для экрана входа
//! и иконка окна (панель задач во время работы). Декодирование
//! выполняется один раз на процесс.

use std::sync::OnceLock;

use eframe::egui;

const LOGO_PNG: &[u8] = include_bytes!("../../../packaging/branding/icon-512.png");

static LOGO_RGBA: OnceLock<Option<(Vec<u8>, u32, u32)>> = OnceLock::new();

fn logo_rgba() -> Option<&'static (Vec<u8>, u32, u32)> {
    LOGO_RGBA
        .get_or_init(|| {
            let img = image::load_from_memory(LOGO_PNG).ok()?;
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            Some((rgba.into_raw(), w, h))
        })
        .as_ref()
}

/// Цветное изображение для egui (логотип на экране входа).
pub fn color_image() -> Option<egui::ColorImage> {
    logo_rgba().map(|(rgba, w, h)| {
        egui::ColorImage::from_rgba_unmultiplied([*w as usize, *h as usize], rgba)
    })
}

/// Иконка окна: панель задач Windows и Linux; на macOS иконку берёт
/// бандл `.app` (см. `packaging/macos/Info.plist` и release-_workflow).
pub fn icon_data() -> Option<egui::IconData> {
    logo_rgba().map(|(rgba, w, h)| egui::IconData {
        rgba: rgba.clone(),
        width: *w,
        height: *h,
    })
}