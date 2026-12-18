//! Build-скрипт клиента: вшивает иконку Rupor в Windows-исполняемый файл.
//! На остальных платформах — пустая операция: macOS берёт иконку из
//! бандла `.app`, Linux — из иконки окна, заданной в коде.

fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        // Путь относительный от каталога крейта (client/).
        res.set_icon("../packaging/branding/rupor.ico");
        res.compile()
            .expect("не удалось вшить иконку Windows (нужен rc.exe из MSVC)");
    }
}