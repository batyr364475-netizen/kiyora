//! Запуск оверлея: cargo run --release --features gui --bin majestic-overlay
use majestic_flip::settings::Settings;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from("majestic_flip_settings.json");
    let settings = Settings::load(&path)?;
    majestic_flip::gui::run(settings, path)?;
    Ok(())
}
