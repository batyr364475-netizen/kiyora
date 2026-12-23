//! Реальный цикл сканирования: два цикла на PNG-кадре с паузой по настройкам.
//! Запуск: cargo run --example loop_check -- screen.png <db>
use majestic_flip::settings::Settings;
use majestic_flip::worker::{self, PngSource, ScanEvent};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut settings = Settings::default();
    settings.db_path = args.get(2).cloned().unwrap_or_else(|| "loop.db".into());
    settings.interval_secs = 30;
    let handle = worker::spawn(settings, Box::new(PngSource { path: PathBuf::from(&args[1]) }));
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
