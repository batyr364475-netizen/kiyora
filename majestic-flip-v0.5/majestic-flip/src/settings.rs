//! Настройки приложения, хранятся в JSON рядом с программой.
use crate::ocr::OcrConfig;
use crate::vehicle::TuningRule;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const MIN_INTERVAL_SECS: u64 = 30;
pub const MAX_INTERVAL_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ScanKind {
    /// Таблица объявлений одежды и панель предмета.
    #[default]
    Clothing,
    /// Таблица автомобилей и панель автомобиля (тюнинг).
    Vehicle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub kind: ScanKind,
    /// Интервал сканирования, секунд. Допустимо 30–60.
    pub interval_secs: u64,
    /// Строк таблицы объявлений на экране.
    pub rows: usize,
    pub db_path: String,
    /// Имя или путь к tesseract.exe.
    pub tesseract: String,
    /// Папка с *.traineddata. Пусто — берётся TESSDATA_PREFIX.
    pub tessdata: Option<String>,
    pub rule: TuningRule,
    /// Номер монитора для захвата (0 — основной).
    #[serde(default)]
    pub monitor: usize,
    /// Только для отладки: PNG-файл вместо захвата экрана. По умолчанию не задан.
    #[serde(default)]
    pub debug_frame_file: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            kind: ScanKind::Clothing,
            interval_secs: 45,
            rows: 7,
            db_path: "majestic_flip.db".to_string(),
            tesseract: "tesseract".to_string(),
            tessdata: None,
            rule: TuningRule::default(),
            monitor: 0,
            debug_frame_file: None,
        }
    }
}

impl Settings {
    /// Интервал в допустимых пределах 30–60 секунд.
    pub fn interval(&self) -> u64 {
        self.interval_secs.clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS)
    }

    pub fn ocr_config(&self) -> OcrConfig {
        let mut cfg = OcrConfig::default();
        cfg.binary = self.tesseract.clone();
        cfg.tessdata = self
            .tessdata
            .as_ref()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("TESSDATA_PREFIX").map(PathBuf::from));
        cfg
    }

    /// Файл не найден — настройки по умолчанию.
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(path, text).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_is_clamped_to_30_60() {
        let mut s = Settings::default();
        s.interval_secs = 5;
        assert_eq!(s.interval(), 30);
        s.interval_secs = 600;
        assert_eq!(s.interval(), 60);
        s.interval_secs = 45;
        assert_eq!(s.interval(), 45);
    }

    #[test]
    fn settings_round_trip_through_file() {
        let path = std::env::temp_dir().join(format!("mf_settings_{}.json", std::process::id()));
        let mut s = Settings::default();
        s.interval_secs = 50;
        s.save(&path).unwrap();
        let back = Settings::load(&path).unwrap();
        assert_eq!(back, s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let path = std::env::temp_dir().join("mf_definitely_missing_settings.json");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    }
}
