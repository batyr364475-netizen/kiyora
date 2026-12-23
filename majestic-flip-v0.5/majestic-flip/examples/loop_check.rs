//! Фоновый цикл сканирования (worker::spawn) с реальным захватом экрана.
//! Запуск: cargo run --features gui --example loop_check -- live <db> [png]
//! С аргументом png вместо экрана используется PNG-файл (только для отладки).
use majestic_flip::settings::Settings;
use majestic_flip::worker::{self, FrameSource, PngSource, ScanEvent, ScreenSource};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut settings = Settings::default();
    settings.db_path = args.get(2).cloned().unwrap_or_else(|| "loop.db".into());
    settings.interval_secs = 30;
    let source: Box<dyn FrameSource> = match args.get(3) {
        Some(png) => Box::new(PngSource { path: PathBuf::from(png) }),
        None => Box::new(ScreenSource { monitor: settings.monitor }),
    };
    let handle = worker::spawn(settings, source);
    let mut cycles = 0;
    while cycles < 2 {
        match handle.events.recv_timeout(std::time::Duration::from_secs(120)) {
            Ok(ev) => {
                println!("{ev:?}");
                if matches!(ev, ScanEvent::Cycle { .. }) {
                    cycles += 1;
                }
            }
            Err(e) => {
                println!("таймаут: {e}");
                break;
            }
        }
    }
    handle.stop.store(true, Ordering::Relaxed);
    handle.join.join().unwrap();
    println!("остановлено");
}
