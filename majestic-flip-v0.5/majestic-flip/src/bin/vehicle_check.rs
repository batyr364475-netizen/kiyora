//! Проверка сканера транспорта на скриншоте страницы «Транспорт» (1920×1080).
//! Пример: vehicle_check screen.png --db vehicles.db [--engine 4 --transmission 3 --turbo 1]
//! Идентификаторы продавцов в выводе не печатаются, только хэш-ID.
use majestic_flip::ocr::OcrConfig;
use majestic_flip::reader;
use majestic_flip::scanner::{self, VehiclePanel};
use majestic_flip::storage::Store;
use majestic_flip::vehicle::TuningRule;
use majestic_flip::worker::unix_now;
use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).ok_or("использование: vehicle_check <скриншот.png> [--db путь] [--engine N --transmission N --turbo N]")?;
    let mut cfg = OcrConfig::default();
    cfg.tessdata = std::env::var_os("TESSDATA_PREFIX").map(PathBuf::from);
    let mut rule = TuningRule::default();
    let mut db = "vehicles.db".to_string();
    let mut i = 2;
    while i + 1 < args.len() {
        let v = args[i + 1].clone();
        match args[i].as_str() {
            "--db" => db = v,
            "--engine" => rule.engine = v.parse()?,
            "--transmission" => rule.transmission = v.parse()?,
            "--turbo" => rule.turbo = v.parse()?,
            other => return Err(format!("неизвестный аргумент: {other}").into()),
        }
        i += 2;
    }
    let img = image::open(path)?.to_rgba8();
    let raw = reader::read_vehicle_panel(&img, &cfg)?;
    println!("Панель: «{}» (уверенность {:.0}%), тюнинг: {}", raw.title, raw.title_conf, raw.tuning.key());
    let panel = VehiclePanel {
        title: raw.title.clone(),
        title_conf: raw.title_conf,
        static_text: raw.static_text.clone(),
        lot_price: majestic_flip::parse::parse_money(&raw.lot_price_text),
        tuning: raw.tuning.clone(),
    };
    println!("Цена лота в панели: {:?}", panel.lot_price);
    let rows = reader::read_vehicle_table(&img, &cfg, 7)?;
    println!("Строк распознано: {}", rows.len());
    for r in &rows {
        let id = scanner::vehicle_listing_id(&r.static_text, &r.plate_text);
        println!("  id={:?} цена={:?} выбрана={} conf={:.0}", id, r.lot_price_text, r.selected, r.conf);
    }
    let store = Store::open(&db)?;
    let now = unix_now();
    let rep = scanner::ingest_vehicles(&store, &rows, Some(&panel), now)?;
    println!("Добавлено {}, обновлено {}, на проверку {}, отклонено {}", rep.inserted, rep.updated, rep.review, rep.rejected.len());
    for r in &rep.rejected {
        println!("  отклонено: {r}");
    }
    let recs = scanner::vehicle_recommendations(&store, &rule, now)?;
    println!("Рекомендации по правилу (двигатель {}, КПП {}, турбо {}):", rule.engine, rule.transmission, rule.turbo);
    for r in &recs {
        println!("  {} · {} $ · {}", r.listing.title, r.listing.price, r.tuning.key());
    }
    if recs.is_empty() {
        println!("  нет автомобилей, соответствующих правилу");
    }
    Ok(())
}
