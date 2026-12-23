//! Конвейер: строки OCR → проверка → сохранение (без дублей) → оценка цены.
use crate::analysis::{assess, coefficient_of_variation, remove_outliers, Assessment, LiquidityInput};
use crate::model::{Attributes, Category, Observation};
use crate::parse::{parse_listing_id, parse_money};
use crate::reader::VehicleRowRaw;
use crate::storage::StoredListing;
use crate::vehicle::{evaluate, Eligibility, TuningRule, VehicleTuning};
use crate::storage::{Store, Upsert};
use crate::validate::{check_row, Quality, RawRow, MIN_CONF_REJECT, MIN_CONF_TRUSTED};

/// Минимум проверенных объявлений, без которого вердикт не выносится.
pub const MIN_SAMPLES: usize = 3;
/// Окно истории для статистики: 7 дней.
pub const WINDOW_SECS: i64 = 7 * 24 * 3600;

/// Панель выбранного предмета: заголовок и характеристики из правой части экрана.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub title: String,
    pub attributes: Attributes,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IngestReport {
    pub inserted: usize,
    pub updated: usize,
    pub price_changed: usize,
    pub review: usize,
    pub rejected: Vec<String>,
}

/// Сохраняет строки таблицы. Повторная строка с тем же ID обновляет запись,
/// а не создаёт новую. Характеристики, известные по прошлым сканам, сохраняются.
pub fn ingest_table(
    store: &Store,
    category: Category,
    rows: &[RawRow],
    panel: Option<&Panel>,
    now: i64,
) -> rusqlite::Result<IngestReport> {
    let mut report = IngestReport::default();
    for (i, row) in rows.iter().enumerate() {
        let known = match parse_listing_id(&row.id_text) {
            Some(id) => store.get(id)?.map(|s| s.attributes),
            None => None,
        };
        let panel_pair = panel.map(|p| (p.title.as_str(), &p.attributes));
        match check_row(row, category, panel_pair, known.as_ref()) {
            Err(reason) => report.rejected.push(format!("строка {}: {reason}", i + 1)),
            Ok(checked) => {
                let obs = Observation {
                    listing_id: checked.listing_id,
                    category,
                    title: checked.name.clone(),
                    attributes: checked.attributes.clone(),
                    price: checked.price,
                    expires_at: checked.timer_minutes.map(|m| now + i64::from(m) * 60),
                    seen_at: now,
                };
                match store.upsert(&obs, &checked.quality)? {
                    Upsert::Inserted => report.inserted += 1,
                    Upsert::Updated => report.updated += 1,
                    Upsert::PriceChanged => {
                        report.updated += 1;
                        report.price_changed += 1;
                    }
                }
                if matches!(checked.quality, Quality::Review(_)) {
                    report.review += 1;
                }
            }
        }
    }
    Ok(report)
}

/// Оценка цены по проверенной истории объявлений с тем же ключом сопоставления.
/// None, если проверенных аналогов меньше MIN_SAMPLES.
pub fn assess_identity(
    store: &Store,
    identity: &str,
    price: u64,
    now: i64,
) -> rusqlite::Result<Option<Assessment>> {
    let since = now - WINDOW_SECS;
    let prices = store.usable_prices(identity, since, now)?;
    if prices.len() < MIN_SAMPLES {
        return Ok(None);
    }
    let active = store.usable_count(identity, since, now)?;
    let cleaned = remove_outliers(&prices);
    let input = LiquidityInput {
        active_listings: active,
        listings_prev: None,
        price_cv: coefficient_of_variation(&cleaned),
        sales_30d: None,
    };
    Ok(assess(price, &prices, &input))
}

/// Панель открытого автомобиля: модель, ID продавца и цена лота.
#[derive(Debug, Clone, PartialEq)]
pub struct VehiclePanel {
    pub title: String,
    pub title_conf: f32,
    pub static_text: String,
    pub lot_price: Option<u64>,
    pub tuning: VehicleTuning,
}

/// ID продавца: цифры сразу после «#». В панели рядом стоит телефон,
/// поэтому все цифры строки складывать нельзя.
fn seller_id(s: &str) -> String {
    match s.find('#') {
        Some(pos) => s[pos + 1..]
            .chars()
            .skip_while(|c| c.is_whitespace())
            .take_while(|c| c.is_ascii_digit())
            .collect(),
        None => String::new(),
    }
}

/// Номер автомобиля: OCR путает O и 0, I и 1, поэтому нормализуем перед хэшем.
fn normalize_plate(s: &str) -> Option<String> {
    let p: String = s
        .chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' => '1',
            other => other,
        })
        .collect();
    if p.len() >= 4 { Some(p) } else { None }
}

/// Стабильный ID автомобиля по паре (ID продавца, номер). ID продавца в БД не хранится,
/// только хэш. Старший бит отделяет эти ID от ID объявлений одежды.
pub fn vehicle_listing_id(static_text: &str, plate_text: &str) -> Option<u64> {
    let st = seller_id(static_text);
    if st.len() < 3 {
        return None;
    }
    let plate = normalize_plate(plate_text)?;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in format!("{st}|{plate}").bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Some((1u64 << 62) | (h & ((1u64 << 62) - 1)))
}

/// Сохраняет строки таблицы автомобилей. Тюнинг и модель берутся только из панели
/// выбранного автомобиля (строка подсвечена, цена и ID совпадают). Остальные строки
/// и строки без полного тюнинга сохраняются на ручную проверку и не участвуют в рекомендациях.
pub fn ingest_vehicles(
    store: &Store,
    rows: &[VehicleRowRaw],
    panel: Option<&VehiclePanel>,
    now: i64,
) -> rusqlite::Result<IngestReport> {
    let mut report = IngestReport::default();
    for (i, row) in rows.iter().enumerate() {
        let Some(id) = vehicle_listing_id(&row.static_text, &row.plate_text) else {
            report.rejected.push(format!("строка {}: нет ID продавца или номера", i + 1));
            continue;
        };
        let Some(price) = parse_money(&row.lot_price_text) else {
            report.rejected.push(format!("строка {}: цена лота не распознана", i + 1));
            continue;
        };
        if row.conf < MIN_CONF_REJECT {
            report.rejected.push(format!("строка {}: низкая уверенность OCR", i + 1));
            continue;
        }
        let bound = panel.filter(|p| {
            row.selected
                && p.title_conf >= MIN_CONF_TRUSTED
                && !p.title.trim().is_empty()
                && p.lot_price == Some(price)
                && seller_id(&p.static_text) == seller_id(&row.static_text)
                && !seller_id(&row.static_text).is_empty()
        });
        let (title, attributes, mut reasons) = match bound {
            Some(p) => {
                let mut r = Vec::new();
                if !p.tuning.required_known() {
                    r.push("уровни двигателя, КПП или турбо не распознаны".to_string());
                }
                (p.title.clone(), p.tuning.to_attributes(), r)
            }
            None => match store.get(id)? {
                Some(old) if !old.title.is_empty() && !old.attributes.is_empty() => {
                    (old.title, old.attributes, Vec::new())
                }
                _ => (
                    String::new(),
                    Attributes::new(),
                    vec!["модель и тюнинг не подтверждены: откройте карточку автомобиля".to_string()],
                ),
            },
        };
        if let Some(t) = attributes.get("тюнинг").and_then(|k| VehicleTuning::from_key(k)) {
            if !t.required_known() && reasons.is_empty() {
                reasons.push("уровни двигателя, КПП или турбо не распознаны".to_string());
            }
        }
        let obs = Observation {
            listing_id: id,
            category: Category::Vehicle,
            title,
            attributes,
            price,
            expires_at: None,
            seen_at: now,
        };
        let quality = if reasons.is_empty() { Quality::Trusted } else { Quality::Review(reasons) };
        match store.upsert(&obs, &quality)? {
            Upsert::Inserted => report.inserted += 1,
            Upsert::Updated => report.updated += 1,
            Upsert::PriceChanged => {
                report.updated += 1;
                report.price_changed += 1;
            }
        }
        if matches!(quality, Quality::Review(_)) {
            report.review += 1;
        }
    }
    Ok(report)
}

#[derive(Debug, Clone, PartialEq)]
pub struct VehicleRecommendation {
    pub listing: StoredListing,
    pub tuning: VehicleTuning,
}

/// Рекомендации: только проверенные автомобили, у которых все обязательные условия выполнены.
pub fn vehicle_recommendations(
    store: &Store,
    rule: &TuningRule,
    now: i64,
) -> rusqlite::Result<Vec<VehicleRecommendation>> {
    let mut out = Vec::new();
    for listing in store.usable_by_category("vehicle", now - WINDOW_SECS, now)? {
        let Some(tuning) = listing.attributes.get("тюнинг").and_then(|k| VehicleTuning::from_key(k)) else {
            continue;
        };
        if evaluate(&tuning, rule) == Eligibility::Eligible {
            out.push(VehicleRecommendation { listing, tuning });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const NOW: i64 = 1_800_000_000;

    fn panel() -> Panel {
        Panel {
            title: "КОРИЧНЕВАЯ ПИЖАМНАЯ ФУТБОЛКА С ДЛИННЫМ РУКАВОМ".into(),
            attributes: [
                ("тип одежды".to_string(), "Верх".to_string()),
                ("происхождение".to_string(), "Кейс Летний пропуск 2024".to_string()),
            ]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
        }
    }

    /// Строки, переписанные с реального OCR скриншота (раздел «Одежда», таблица объявлений).
    fn real_rows() -> Vec<RawRow> {
        vec![
            RawRow {
                id_text: "1886498".into(),
                name_text: "Коричневая пижамная футболка с длинным рукавом".into(),
                price_text: "$11 500 000".into(),
                timer_text: "1д. 2ч.".into(),
                conf: 92.0,
            },
            RawRow {
                id_text: "1884839".into(),
                name_text: "Зеленая пижамная футболка с длинным рукавом".into(),
                price_text: "$17 400 000".into(),
                timer_text: "16ч. 24м.".into(),
                conf: 92.0,
            },
        ]
    }

    #[test]
    fn first_scan_inserts_and_flags_unknown_rows() {
        let store = Store::in_memory().unwrap();
        let rep = ingest_table(&store, Category::Clothing, &real_rows(), Some(&panel()), NOW).unwrap();
        assert_eq!(rep.inserted, 2);
        assert_eq!(rep.review, 1);
        assert_eq!(store.count().unwrap(), 2);
    }

    #[test]
    fn repeated_scan_does_not_add_duplicates() {
        let store = Store::in_memory().unwrap();
        ingest_table(&store, Category::Clothing, &real_rows(), Some(&panel()), NOW).unwrap();
        let rep = ingest_table(&store, Category::Clothing, &real_rows(), Some(&panel()), NOW + 60).unwrap();
        assert_eq!(rep.inserted, 0);
        assert_eq!(rep.updated, 2);
        assert_eq!(store.count().unwrap(), 2);
    }

    #[test]
    fn attributes_known_once_stay_known_without_panel() {
        let store = Store::in_memory().unwrap();
        ingest_table(&store, Category::Clothing, &real_rows(), Some(&panel()), NOW).unwrap();
        // следующий скан без открытой панели не должен понизить доверие
        let rep = ingest_table(&store, Category::Clothing, &real_rows(), None, NOW + 60).unwrap();
        assert_eq!(rep.review, 1, "только строка без известных характеристик");
    }

    #[test]
    fn rejected_rows_are_reported_and_not_stored() {
        let store = Store::in_memory().unwrap();
        let bad = vec![RawRow {
            id_text: "18?6498".into(),
            name_text: "Коричневая футболка".into(),
            price_text: "$11 500 000".into(),
            timer_text: String::new(),
            conf: 90.0,
        }];
        let rep = ingest_table(&store, Category::Clothing, &bad, None, NOW).unwrap();
        assert_eq!(rep.rejected.len(), 1);
        assert_eq!(store.count().unwrap(), 0);
    }

    #[test]
    fn no_verdict_without_enough_trusted_samples() {
        let store = Store::in_memory().unwrap();
        ingest_table(&store, Category::Clothing, &real_rows(), Some(&panel()), NOW).unwrap();
        let identity = crate::identity::identity_key(
            Category::Clothing,
            "Коричневая пижамная футболка с длинным рукавом",
            &panel().attributes,
        );
        assert!(assess_identity(&store, &identity, 11_500_000, NOW).unwrap().is_none());
    }

    #[test]
    fn verdict_appears_with_enough_trusted_samples() {
        let store = Store::in_memory().unwrap();
        let attrs = panel().attributes;
        let name = "Коричневая пижамная футболка с длинным рукавом";
        for (i, price) in [500_000u64, 510_000, 490_000, 505_000].iter().enumerate() {
            let obs = Observation {
                listing_id: 1_000_000 + i as u64,
                category: Category::Clothing,
                title: name.into(),
                attributes: attrs.clone(),
                price: *price,
                expires_at: None,
                seen_at: NOW,
            };
            store.upsert(&obs, &Quality::Trusted).unwrap();
        }
        let identity = crate::identity::identity_key(Category::Clothing, name, &attrs);
        let a = assess_identity(&store, &identity, 280_000, NOW).unwrap().unwrap();
        assert!(a.deviation_percent < -40.0);
    }

    // ---------- транспорт ----------

    fn full_tuning() -> VehicleTuning {
        VehicleTuning { engine: Some(4), brakes: Some(3), transmission: Some(3), turbo: Some(1), other: Some(0) }
    }

    fn vpanel(tuning: VehicleTuning) -> VehiclePanel {
        VehiclePanel {
            title: "[RL] BLAU & WEISS 3 G20".into(),
            title_conf: 92.0,
            static_text: "#178796 © 60531412".into(),
            lot_price: Some(3_150_000),
            tuning,
        }
    }

    fn vrow(selected: bool, static_text: &str, plate: &str, price: &str) -> VehicleRowRaw {
        VehicleRowRaw {
            static_text: static_text.into(),
            plate_text: plate.into(),
            lot_price_text: price.into(),
            conf: 89.0,
            selected,
        }
    }

    #[test]
    fn plate_ocr_lookalikes_give_same_id() {
        assert_eq!(
            vehicle_listing_id("#178796", "4OCM819"),
            vehicle_listing_id("#178796", "40CM819")
        );
    }

    #[test]
    fn seller_id_ignores_phone_digits() {
        assert_eq!(seller_id("#178796 © 60531412"), "178796");
        assert_eq!(seller_id("#178796"), "178796");
    }

    #[test]
    fn selected_row_bound_to_panel_is_trusted_and_recommended() {
        let store = Store::in_memory().unwrap();
        let rows = vec![vrow(true, "#178796", "40CM819", "$3 150 000")];
        let rep = ingest_vehicles(&store, &rows, Some(&vpanel(full_tuning())), NOW).unwrap();
        assert_eq!(rep.inserted, 1);
        assert_eq!(rep.review, 0);
        let recs = vehicle_recommendations(&store, &TuningRule::default(), NOW).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].listing.title, "[RL] BLAU & WEISS 3 G20");
    }

    #[test]
    fn unselected_row_is_review_not_recommended() {
        let store = Store::in_memory().unwrap();
        let rows = vec![vrow(false, "#178796", "40CM819", "$3 150 000")];
        let rep = ingest_vehicles(&store, &rows, Some(&vpanel(full_tuning())), NOW).unwrap();
        assert_eq!(rep.review, 1);
        assert!(vehicle_recommendations(&store, &TuningRule::default(), NOW).unwrap().is_empty());
    }

    #[test]
    fn price_mismatch_does_not_bind_panel() {
        let store = Store::in_memory().unwrap();
        let rows = vec![vrow(true, "#178796", "40CM819", "$3 200 000")];
        let rep = ingest_vehicles(&store, &rows, Some(&vpanel(full_tuning())), NOW).unwrap();
        assert_eq!(rep.review, 1);
        assert!(vehicle_recommendations(&store, &TuningRule::default(), NOW).unwrap().is_empty());
    }

    #[test]
    fn wrong_engine_is_excluded_from_recommendations() {
        let store = Store::in_memory().unwrap();
        let mut t = full_tuning();
        t.engine = Some(3);
        let rows = vec![vrow(true, "#178796", "40CM819", "$3 150 000")];
        ingest_vehicles(&store, &rows, Some(&vpanel(t)), NOW).unwrap();
        assert!(vehicle_recommendations(&store, &TuningRule::default(), NOW).unwrap().is_empty());
    }

    #[test]
    fn unknown_transmission_goes_to_review() {
        let store = Store::in_memory().unwrap();
        let mut t = full_tuning();
        t.transmission = None;
        let rows = vec![vrow(true, "#178796", "40CM819", "$3 150 000")];
        let rep = ingest_vehicles(&store, &rows, Some(&vpanel(t)), NOW).unwrap();
        assert_eq!(rep.review, 1);
        assert!(vehicle_recommendations(&store, &TuningRule::default(), NOW).unwrap().is_empty());
    }

    #[test]
    fn unknown_brakes_do_not_block_recommendation() {
        let store = Store::in_memory().unwrap();
        let mut t = full_tuning();
        t.brakes = None;
        let rows = vec![vrow(true, "#178796", "40CM819", "$3 150 000")];
        ingest_vehicles(&store, &rows, Some(&vpanel(t)), NOW).unwrap();
        assert_eq!(vehicle_recommendations(&store, &TuningRule::default(), NOW).unwrap().len(), 1);
    }

    #[test]
    fn rescan_of_same_vehicle_does_not_duplicate_and_keeps_tuning() {
        let store = Store::in_memory().unwrap();
        let rows = vec![vrow(true, "#178796", "40CM819", "$3 150 000")];
        ingest_vehicles(&store, &rows, Some(&vpanel(full_tuning())), NOW).unwrap();
        // следующий скан без открытой панели не должен стереть тюнинг
        let rows2 = vec![vrow(false, "#178796", "40CM819", "$3 150 000")];
        let rep = ingest_vehicles(&store, &rows2, None, NOW + 60).unwrap();
        assert_eq!(rep.inserted, 0);
        assert_eq!(store.count().unwrap(), 1);
        assert_eq!(vehicle_recommendations(&store, &TuningRule::default(), NOW + 60).unwrap().len(), 1);
    }
}
