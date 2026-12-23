use crate::identity::identity_keys;
use crate::model::{Attributes, Category};
use crate::parse::{normalize_name, parse_listing_id, parse_money, parse_timer_minutes};
use std::collections::HashSet;

/// Ниже этого порога строка отбрасывается полностью.
pub const MIN_CONF_REJECT: f32 = 40.0;
/// Ниже этого порога строка не попадает в статистику, но сохраняется для проверки.
pub const MIN_CONF_TRUSTED: f32 = 70.0;
/// Цена ниже этого значения почти наверняка ошибка OCR.
pub const MIN_PRICE: u64 = 100;
/// Доля совпавших слов названия: ниже — строка и панель предмета не относятся друг к другу.
pub const MIN_NAME_SIMILARITY: f64 = 0.9;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quality {
    /// Все проверки пройдены: используется в статистике и расчётах.
    Trusted,
    /// Исправлено вручную: используется в статистике.
    Manual,
    /// Сохранено, но в статистику не попадает; причины указаны.
    Review(Vec<String>),
    /// Не сохраняется.
    Rejected(String),
}

impl Quality {
    pub fn is_usable(&self) -> bool {
        matches!(self, Quality::Trusted | Quality::Manual)
    }

    pub fn db_tag(&self) -> &'static str {
        match self {
            Quality::Trusted => "trusted",
            Quality::Manual => "manual",
            Quality::Review(_) => "review",
            Quality::Rejected(_) => "rejected",
        }
    }

    pub fn reasons(&self) -> String {
        match self {
            Quality::Review(r) => r.join("; "),
            Quality::Rejected(r) => r.clone(),
            _ => String::new(),
        }
    }
}

/// Сырая строка таблицы после OCR: тексты колонок и минимальная уверенность.
#[derive(Debug, Clone, PartialEq)]
pub struct RawRow {
    pub id_text: String,
    pub name_text: String,
    pub price_text: String,
    pub timer_text: String,
    pub conf: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedRow {
    pub listing_id: u64,
    pub name: String,
    pub price: u64,
    pub timer_minutes: Option<u32>,
    pub attributes: Attributes,
    pub quality: Quality,
}

/// Слово содержит одновременно латиницу и кириллицу: признак ошибки OCR.
pub fn mixed_script(text: &str) -> bool {
    text.split_whitespace().any(|w| {
        w.chars().any(|c| c.is_ascii_alphabetic())
            && w.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
    })
}

/// Совпадение названий по доле общих слов (уже нормализованные строки).
pub fn name_matches(a: &str, b: &str) -> bool {
    let ta: HashSet<&str> = a.split_whitespace().collect();
    let tb: HashSet<&str> = b.split_whitespace().collect();
    if ta.is_empty() || tb.is_empty() {
        return false;
    }
    let common = ta.intersection(&tb).count();
    common as f64 / ta.len().max(tb.len()) as f64 >= MIN_NAME_SIMILARITY
}

/// Проверка одной строки.
///
/// - `panel`: заголовок и характеристики выбранного предмета. Применяются только
///   к строке, название которой совпадает с заголовком панели.
/// - `known`: характеристики, сохранённые раньше для этого listing_id (из БД).
///
/// Err — строка отбрасывается (нет ID, цены или надёжного текста).
/// Ok с Quality::Review — строка сохраняется, но не участвует в статистике.
pub fn check_row(
    raw: &RawRow,
    category: Category,
    panel: Option<(&str, &Attributes)>,
    known: Option<&Attributes>,
) -> Result<CheckedRow, String> {
    if raw.conf < MIN_CONF_REJECT {
        return Err(format!("низкая уверенность OCR ({:.0}%)", raw.conf));
    }
    let listing_id = parse_listing_id(&raw.id_text)
        .ok_or_else(|| format!("ID не распознан: «{}»", raw.id_text))?;
    let price = parse_money(&raw.price_text)
        .ok_or_else(|| format!("цена не распознана: «{}»", raw.price_text))?;
    let name = raw.name_text.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().filter(|c| c.is_alphabetic()).count() < 3 {
        return Err("название не распознано".to_string());
    }

    let mut reasons = Vec::new();
    if price < MIN_PRICE {
        reasons.push(format!("подозрительно низкая цена: {price}"));
    }
    if raw.conf < MIN_CONF_TRUSTED {
        reasons.push(format!(
            "уверенность OCR {:.0}% ниже {:.0}%",
            raw.conf, MIN_CONF_TRUSTED
        ));
    }
    if mixed_script(&name) {
        reasons.push("слово содержит смесь латиницы и кириллицы".to_string());
    }

    let from_panel = match panel {
        Some((header, attrs))
            if name_matches(&normalize_name(&name), &normalize_name(header)) =>
        {
            Some(attrs.clone())
        }
        _ => None,
    };
    let attributes = from_panel
        .or_else(|| known.filter(|a| !a.is_empty()).cloned())
        .unwrap_or_default();

    let missing: Vec<&str> = identity_keys(category)
        .iter()
        .copied()
        .filter(|k| !attributes.contains_key(*k))
        .collect();
    if attributes.is_empty() {
        reasons.push("характеристики не подтверждены: откройте карточку этого предмета".to_string());
    } else if !missing.is_empty() {
        reasons.push(format!("нет характеристик: {}", missing.join(", ")));
    }

    let timer_minutes = parse_timer_minutes(&raw.timer_text);
    let quality = if reasons.is_empty() {
        Quality::Trusted
    } else {
        Quality::Review(reasons)
    };
    Ok(CheckedRow {
        listing_id,
        name,
        price,
        timer_minutes,
        attributes,
        quality,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn panel_attrs() -> Attributes {
        [
            ("тип одежды".to_string(), "Верх".to_string()),
            (
                "происхождение".to_string(),
                "Кейс Летний пропуск 2024".to_string(),
            ),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>()
    }

    fn raw(id: &str, name: &str, price: &str, conf: f32) -> RawRow {
        RawRow {
            id_text: id.into(),
            name_text: name.into(),
            price_text: price.into(),
            timer_text: "1д. 2ч.".into(),
            conf,
        }
    }

    #[test]
    fn row_matching_open_panel_is_trusted() {
        let attrs = panel_attrs();
        let r = raw("1886498", "Коричневая пижамная футболка с длинным рукавом", "$11 500 000", 92.0);
        let c = check_row(
            &r,
            Category::Clothing,
            Some(("КОРИЧНЕВАЯ ПИЖАМНАЯ ФУТБОЛКА С ДЛИННЫМ РУКАВОМ", &attrs)),
            None,
        )
        .unwrap();
        assert_eq!(c.quality, Quality::Trusted);
        assert_eq!(c.price, 11_500_000);
        assert_eq!(c.timer_minutes, Some(1560));
    }

    #[test]
    fn other_colour_without_panel_is_review() {
        let attrs = panel_attrs();
        let r = raw("1884839", "Зеленая пижамная футболка с длинным рукавом", "$17 400 000", 92.0);
        let c = check_row(
            &r,
            Category::Clothing,
            Some(("КОРИЧНЕВАЯ ПИЖАМНАЯ ФУТБОЛКА С ДЛИННЫМ РУКАВОМ", &attrs)),
            None,
        )
        .unwrap();
        assert!(matches!(c.quality, Quality::Review(_)));
        assert!(c.attributes.is_empty());
    }

    #[test]
    fn previously_known_attributes_keep_trust() {
        let attrs = panel_attrs();
        let r = raw("1884839", "Зеленая пижамная футболка с длинным рукавом", "$17 400 000", 92.0);
        let c = check_row(&r, Category::Clothing, None, Some(&attrs)).unwrap();
        assert_eq!(c.quality, Quality::Trusted);
    }

    #[test]
    fn low_confidence_row_is_rejected() {
        let r = raw("1886498", "Коричневая футболка", "$11 500 000", 30.0);
        assert!(check_row(&r, Category::Clothing, None, None).is_err());
    }

    #[test]
    fn price_without_dollar_sign_is_rejected() {
        let r = raw("1886498", "Коричневая футболка", "11 500 000", 92.0);
        assert!(check_row(&r, Category::Clothing, None, None).is_err());
    }

    #[test]
    fn mixed_script_word_goes_to_review() {
        let attrs = panel_attrs();
        let r = raw("1886498", "Коричневая пижамная футболка сo", "$11 500 000", 92.0);
        let c = check_row(&r, Category::Clothing, None, Some(&attrs)).unwrap();
        assert!(matches!(c.quality, Quality::Review(ref v) if v.iter().any(|s| s.contains("смесь"))));
    }

    #[test]
    fn medium_confidence_goes_to_review() {
        let attrs = panel_attrs();
        let r = raw("1886498", "Коричневая футболка", "$11 500 000", 55.0);
        let c = check_row(&r, Category::Clothing, None, Some(&attrs)).unwrap();
        assert!(matches!(c.quality, Quality::Review(_)));
    }
}
