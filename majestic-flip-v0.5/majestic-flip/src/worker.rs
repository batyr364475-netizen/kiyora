//! Непрерывный цикл сканирования в отдельном потоке.
//! Источник кадров подменяется: в Windows это xcap, в тестах — PNG-файл.
use crate::model::Category;
use crate::ocr::OcrConfig;
use crate::reader;
use crate::scanner::{ingest_table, IngestReport, Panel};
use crate::settings::{ScanKind, Settings};
use crate::parse::parse_money;
use crate::scanner::{ingest_vehicles, VehiclePanel};
use crate::storage::Store;
use crate::validate::MIN_CONF_TRUSTED;
use image::RgbaImage;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub trait FrameSource: Send {
    fn grab(&mut self) -> Result<RgbaImage, String>;
}

/// Кадр из PNG-файла (для проверки без игры).
pub struct PngSource {
    pub path: PathBuf,
}

impl FrameSource for PngSource {
    fn grab(&mut self) -> Result<RgbaImage, String> {
        image::open(&self.path)
            .map(|i| i.to_rgba8())
            .map_err(|e| e.to_string())
    }
}

/// Реальный захват экрана через xcap. `monitor` — номер монитора (0 — основной).
/// Работает в фоновом потоке цикла сканирования, интерфейс не ждёт захвата.
pub struct ScreenSource {
    pub monitor: usize,
}

impl FrameSource for ScreenSource {
    fn grab(&mut self) -> Result<RgbaImage, String> {
        crate::screen::capture_monitor(self.monitor).map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScanEvent {
    Started,
    Cycle { at: i64, report: IngestReport, panel_used: bool },
    Failed(String),
    Stopped,
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Один цикл: панель выбранного предмета → таблица → сохранение в SQLite.
/// Кадр не 1920×1080 вызывает ошибку, цикл при этом не падает.
pub fn scan_frame(
    store: &Store,
    img: &RgbaImage,
    cfg: &OcrConfig,
    rows: usize,
    now: i64,
) -> Result<(IngestReport, bool), String> {
    let (title, conf) = reader::read_detail_title(img, cfg).map_err(|e| e.to_string())?;
    let attributes = reader::read_detail_attributes(img, cfg).map_err(|e| e.to_string())?;
    let panel = if conf >= MIN_CONF_TRUSTED && !title.is_empty() {
        Some(Panel { title, attributes })
    } else {
        None
    };
    let raw = reader::read_listing_table(img, cfg, rows).map_err(|e| e.to_string())?;
    let report =
        ingest_table(store, Category::Clothing, &raw, panel.as_ref(), now).map_err(|e| e.to_string())?;
    Ok((report, panel.is_some()))
}

/// Один цикл для автомобилей: панель открытого автомобиля → таблица → SQLite.
pub fn scan_vehicle_frame(
    store: &Store,
    img: &RgbaImage,
    cfg: &OcrConfig,
    rows: usize,
    now: i64,
) -> Result<(IngestReport, bool), String> {
    let raw = reader::read_vehicle_panel(img, cfg).map_err(|e| e.to_string())?;
    let used = raw.title_conf >= MIN_CONF_TRUSTED && !raw.title.trim().is_empty();
    let panel = if used {
        Some(VehiclePanel {
            title: raw.title.clone(),
            title_conf: raw.title_conf,
            static_text: raw.static_text.clone(),
            lot_price: parse_money(&raw.lot_price_text),
            tuning: raw.tuning.clone(),
        })
    } else {
        None
    };
    let table = reader::read_vehicle_table(img, cfg, rows).map_err(|e| e.to_string())?;
    let report = ingest_vehicles(store, &table, panel.as_ref(), now).map_err(|e| e.to_string())?;
    Ok((report, used))
}

/// Выбор сканера по настройкам.
pub fn scan_any(
    store: &Store,
    img: &RgbaImage,
    cfg: &OcrConfig,
    settings: &Settings,
    now: i64,
) -> Result<(IngestReport, bool), String> {
    match settings.kind {
        ScanKind::Clothing => scan_frame(store, img, cfg, settings.rows, now),
        ScanKind::Vehicle => scan_vehicle_frame(store, img, cfg, settings.rows, now),
    }
}

/// Цикл до сигнала остановки. Интервал ожидания проверяет stop каждые 200 мс.
pub fn run_loop(
    source: &mut dyn FrameSource,
    settings: &Settings,
    stop: &AtomicBool,
    tx: &Sender<ScanEvent>,
) {
    let store = match Store::open(&settings.db_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(ScanEvent::Failed(format!("БД: {e}")));
            let _ = tx.send(ScanEvent::Stopped);
            return;
        }
    };
    let cfg = settings.ocr_config();
    let _ = tx.send(ScanEvent::Started);
    while !stop.load(Ordering::Relaxed) {
        let now = unix_now();
        let result = source
            .grab()
            .and_then(|img| scan_any(&store, &img, &cfg, settings, now));
        let event = match result {
            Ok((report, panel_used)) => ScanEvent::Cycle { at: now, report, panel_used },
            Err(e) => ScanEvent::Failed(e),
        };
        if tx.send(event).is_err() {
            break;
        }
        let deadline = Instant::now() + Duration::from_secs(settings.interval());
        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(200));
        }
    }
    let _ = tx.send(ScanEvent::Stopped);
}

pub struct ScanHandle {
    pub stop: Arc<AtomicBool>,
    pub events: Receiver<ScanEvent>,
    pub join: JoinHandle<()>,
}

pub fn spawn(settings: Settings, mut source: Box<dyn FrameSource>) -> ScanHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = channel();
    let stop_clone = Arc::clone(&stop);
    let join = thread::spawn(move || run_loop(source.as_mut(), &settings, &stop_clone, &tx));
    ScanHandle { stop, events: rx, join }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingSource;
    impl FrameSource for FailingSource {
        fn grab(&mut self) -> Result<RgbaImage, String> {
            Err("нет кадра".into())
        }
    }

    #[test]
    fn wrong_resolution_is_error_not_panic() {
        let store = Store::in_memory().unwrap();
        let small = RgbaImage::new(1280, 720);
        let cfg = OcrConfig::default();
        assert!(scan_frame(&store, &small, &cfg, 7, 0).is_err());
        assert_eq!(store.count().unwrap(), 0);
    }

    #[test]
    fn vehicle_wrong_resolution_is_error() {
        let store = Store::in_memory().unwrap();
        let small = RgbaImage::new(800, 600);
        assert!(scan_vehicle_frame(&store, &small, &OcrConfig::default(), 7, 0).is_err());
    }

    #[test]
    fn stop_before_start_emits_started_and_stopped_only() {
        let dir = std::env::temp_dir().join(format!("mf_loop_{}.db", std::process::id()));
        let mut settings = Settings::default();
        settings.db_path = dir.to_string_lossy().to_string();
        let stop = AtomicBool::new(true);
        let (tx, rx) = channel();
        run_loop(&mut FailingSource, &settings, &stop, &tx);
        let events: Vec<ScanEvent> = rx.try_iter().collect();
        assert_eq!(events, vec![ScanEvent::Started, ScanEvent::Stopped]);
        let _ = std::fs::remove_file(&dir);
    }

    #[test]
    fn failing_source_reports_error_and_keeps_running_until_stop() {
        let dir = std::env::temp_dir().join(format!("mf_loop2_{}.db", std::process::id()));
        let mut settings = Settings::default();
        settings.db_path = dir.to_string_lossy().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let stop2 = Arc::clone(&stop);
        let h = thread::spawn(move || {
            let mut src = FailingSource;
            run_loop(&mut src, &settings, &stop2, &tx);
        });
        // первый цикл сразу даёт Failed; затем ждём внутри интервала и останавливаем
        let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first, ScanEvent::Started);
        let second = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(second, ScanEvent::Failed("нет кадра".into()));
        stop.store(true, Ordering::Relaxed);
        h.join().unwrap();
        let rest: Vec<ScanEvent> = rx.try_iter().collect();
        assert_eq!(rest.last(), Some(&ScanEvent::Stopped));
        let _ = std::fs::remove_file(&dir);
    }
}
