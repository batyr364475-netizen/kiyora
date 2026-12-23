//! Проверка OCR на реальном скриншоте 1920×1080 и запись результата в SQLite.
//! Пример: ocr-check screen.png --db majestic_flip.db --rows 7
use majestic_flip::model::Category;
use majestic_flip::ocr::OcrConfig;
use majestic_flip::reader;
use majestic_flip::scanner::{self, Panel};
use majestic_flip::storage::Store;
use majestic_flip::validate::MIN_CONF_TRUSTED;
use std::error::Error;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let image_path = args
        .get(1)
        .ok_or("использование: ocr-check <скриншот.png> [--db путь] [--rows N] [--tessdata папка]")?;
    let mut db = "majestic_flip.db".to_string();
    let mut rows: usize = 7;
    let mut cfg = OcrConfig::default();
    cfg.tessdata = std::env::var_os("TESSDATA_PREFIX").map(PathBuf::from);

    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                db = args.get(i + 1).ok_or("--db требует путь")?.clone();
                i += 2;
            }
            "--rows" => {
                rows = args.get(i + 1).ok_or("--rows требует число")?.parse()?;
                i += 2;
            }
            "--tessdata" => {
                cfg.tessdata = Some(PathBuf::from(args.get(i + 1).ok_or("--tessdata требует путь")?));
                i += 2;
            }
            other => return Err(format!("неизвестный аргумент: {other}").into()),
        }
    }

    let img = image::open(image_path)?.to_rgba8();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;

    let (title, title_conf) = reader::read_detail_title(&img, &cfg)?;
    let attributes = reader::read_detail_attributes(&img, &cfg)?;
    println!("Заголовок: «{title}» (уверенность {title_conf:.0}%)");
    println!("Характеристики: {attributes:?}");

    let panel = if title_conf >= MIN_CONF_TRUSTED {
        Some(Panel { title, attributes })
    } else {
        println!("Панель не используется: низкая уверенность заголовка");
        None
    };

    let raw = reader::read_listing_table(&img, &cfg, rows)?;
    println!("Строк распознано: {}", raw.len());
    for r in &raw {
        println!(
            "  RAW id={:?} name={:?} price={:?} timer={:?} conf={:.0}",
            r.id_text, r.name_text, r.price_text, r.timer_text, r.conf
        );
    }

    let store = Store::open(&db)?;
    let report = scanner::ingest_table(&store, Category::Clothing, &raw, panel.as_ref(), now)?;
    println!(
        "Добавлено: {}, обновлено: {}, изменилась цена: {}, на проверку: {}",
        report.inserted, report.updated, report.price_changed, report.review
    );
    for r in &report.rejected {
        println!("  отклонено: {r}");
    }
    println!("БД {db}: записей всего {}", store.count()?);
    Ok(())
}
