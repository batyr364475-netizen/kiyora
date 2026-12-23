//! Живая проверка: кадр получается через xcap (ScreenSource), далее OCR, SQLite.
//! Запуск: cargo run --features gui --example live_check -- clothing|vehicle <db> <число_циклов>
use majestic_flip::settings::{ScanKind, Settings};
use majestic_flip::storage::Store;
use majestic_flip::worker::{scan_any, unix_now, FrameSource, ScreenSource};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let kind = match args.get(1).map(String::as_str) {
        Some("vehicle") => ScanKind::Vehicle,
        _ => ScanKind::Clothing,
    };
    let db = args.get(2).cloned().unwrap_or_else(|| "live.db".into());
    let runs: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2);

    let mut settings = Settings::default();
    settings.kind = kind;
    settings.db_path = db.clone();
    let cfg = settings.ocr_config();
    let store = Store::open(&db).expect("БД");
    let mut source = ScreenSource { monitor: 0 };

    for run in 1..=runs {
        let img = match source.grab() {
            Ok(i) => i,
            Err(e) => {
                println!("цикл {run}: ошибка захвата: {e}");
                continue;
            }
        };
        println!("цикл {run}: кадр {}x{} получен через xcap", img.width(), img.height());
        if let Ok(dump) = std::env::var("MF_DUMP_FRAME") {
            let _ = img.save(&dump);
        }
        match scan_any(&store, &img, &cfg, &settings, unix_now()) {
            Ok((rep, panel)) => println!(
                "  добавлено {}, обновлено {}, изменилась цена {}, на проверку {}, отклонено {}, панель {}",
                rep.inserted, rep.updated, rep.price_changed, rep.review, rep.rejected.len(), panel
            ),
            Err(e) => println!("  ошибка OCR/сохранения: {e}"),
        }
    }
    println!("записей в БД: {}", store.count().unwrap_or(-1));
}
