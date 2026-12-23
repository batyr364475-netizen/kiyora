use crate::model::Attributes;
use regex::Regex;
use std::sync::OnceLock;

/// Заменяет неразрывные пробелы: игра и OCR используют их как разделители разрядов.
pub fn clean_spaces(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\u{a0}' || c == '\u{202f}' { ' ' } else { c })
        .collect()
}

fn money_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\$\s*([0-9][0-9 .,]*[0-9]|[0-9])|([0-9][0-9 .,]*[0-9]|[0-9])\s*\$")
            .expect("valid regex")
    })
}

fn timer_unit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d+)\s*([дdчhмm])").expect("valid regex"))
}

fn digit_run_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+").expect("valid regex"))
}

/// Денежная строка: "$11 500 000", "$1.500", "280 000$".
/// None, если знака $ нет или разряды не по шаблону (признак ошибки OCR).
pub fn parse_money(text: &str) -> Option<u64> {
    let text = clean_spaces(text);
    let caps = money_re().captures(&text)?;
    let raw = caps.get(1).or_else(|| caps.get(2))?.as_str();
    let groups: Vec<&str> = raw
        .split(|c: char| c == ' ' || c == '.' || c == ',')
        .filter(|g| !g.is_empty())
        .collect();
    let first = groups.first()?;
    if !(1..=3).contains(&first.len()) {
        return None;
    }
    if !groups[1..].iter().all(|g| g.len() == 3) {
        return None;
    }
    groups.concat().parse::<u64>().ok()
}

/// ID объявления: колонка таблицы, 4–10 цифр. Знак "#" допускается.
pub fn parse_listing_id(text: &str) -> Option<u64> {
    let cleaned = clean_spaces(text);
    let t = cleaned.trim().trim_start_matches('#');
    if (4..=10).contains(&t.len()) && t.chars().all(|c| c.is_ascii_digit()) {
        t.parse::<u64>().ok()
    } else {
        None
    }
}

/// Нормализация названия: нижний регистр, ё→е, без пунктуации, одиночные пробелы.
pub fn normalize_name(text: &str) -> String {
    clean_spaces(text)
        .to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Таймер «1д. 2ч.» → минуты. Консервативно: если число и единица
/// не совпадают по количеству (обрезанный или искажённый OCR), возвращает None,
/// чтобы не занизить срок и не отбросить активное объявление.
pub fn parse_timer_minutes(text: &str) -> Option<u32> {
    let text = clean_spaces(text);
    let units: Vec<_> = timer_unit_re().captures_iter(&text).collect();
    let runs = digit_run_re().find_iter(&text).count();
    if units.is_empty() || units.len() != runs {
        return None;
    }
    let mut total: u32 = 0;
    for c in &units {
        let n: u32 = c[1].parse().ok()?;
        let mult: u32 = match &c[2] {
            "д" | "d" => 1440,
            "ч" | "h" => 60,
            "м" | "m" => 1,
            _ => return None,
        };
        total = total.checked_add(n.checked_mul(mult)?)?;
    }
    Some(total)
}

/// Карточка раздела «Одежда»: «Цена от: $500 Кол-во: 22».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardStats {
    pub min_price: u64,
    pub count: u32,
}

pub fn parse_card_stats(text: &str) -> Option<CardStats> {
    let text = clean_spaces(text);
    let start = text.find("Цена от")?;
    let rest = &text[start..];
    let kol = rest.find("Кол-во")?;
    let min_price = parse_money(&rest[..kol])?;
    let digits: String = rest[kol..]
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    Some(CardStats {
        min_price,
        count: digits.parse().ok()?,
    })
}

/// Строки панели предмета вида «Тип одежды: Верх» → атрибуты.
pub fn parse_attribute_lines(lines: &[String]) -> Attributes {
    let mut out = Attributes::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = normalize_name(k);
            let value = clean_spaces(v)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !key.is_empty() && !value.is_empty() {
                out.insert(key, value);
            }
        }
    }
    out
}


fn tuning_level_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([0-9ЗзОо])\s*[уУyYpPрРvV]").expect("valid regex"))
}

/// Уровень улучшения из плитки «4 ур.». Tesseract путает цифру 3 с «З» и 0 с «О»,
/// поэтому эти буквы пересчитываются. Без маркера «ур» возвращается None.
pub fn parse_tuning_level(text: &str) -> Option<u8> {
    let text = clean_spaces(text);
    let caps = tuning_level_re().captures(&text)?;
    match caps[1].chars().next()? {
        c @ '0'..='9' => Some(c as u8 - b'0'),
        'З' | 'з' => Some(3),
        'О' | 'о' => Some(0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_formats_seen_on_marketplace() {
        assert_eq!(parse_money("$11 500 000"), Some(11_500_000));
        assert_eq!(parse_money("$500"), Some(500));
        assert_eq!(parse_money("280 000$"), Some(280_000));
        assert_eq!(parse_money("$1.500"), Some(1_500));
        assert_eq!(parse_money("$35 555 555"), Some(35_555_555));
    }

    #[test]
    fn money_rejects_bad_ocr_grouping_and_missing_dollar() {
        assert_eq!(parse_money("$500 22"), None);
        assert_eq!(parse_money("$1 2345"), None);
        assert_eq!(parse_money("500"), None);
    }

    #[test]
    fn listing_id_only_digits() {
        assert_eq!(parse_listing_id("1886498"), Some(1_886_498));
        assert_eq!(parse_listing_id(" #1886498 "), Some(1_886_498));
        assert_eq!(parse_listing_id("188"), None);
        assert_eq!(parse_listing_id("18a6498"), None);
    }

    #[test]
    fn name_normalization() {
        assert_eq!(
            normalize_name("КОРИЧНЕВАЯ  пижамная футболка, с длинным рукавом"),
            "коричневая пижамная футболка с длинным рукавом"
        );
        assert_eq!(normalize_name("Ёлка"), "елка");
    }

    #[test]
    fn timer_parses_only_complete_values() {
        assert_eq!(parse_timer_minutes("1д. 2ч."), Some(1560));
        assert_eq!(parse_timer_minutes("16ч. 24м."), Some(984));
        assert_eq!(parse_timer_minutes("1д. 214."), None);
        assert_eq!(parse_timer_minutes("4n. 38m."), None);
    }

    #[test]
    fn card_stats_from_real_ocr_line() {
        let s = parse_card_stats("Цена от: $500 Кол-во: 22").unwrap();
        assert_eq!(s, CardStats { min_price: 500, count: 22 });
    }

    #[test]
    fn attribute_lines_from_real_ocr() {
        let lines = vec![
            "Категория: Одежда и Аксессуары".to_string(),
            "Тип одежды: Верх".to_string(),
            "Происхождение: Кейс Летний пропуск 2024".to_string(),
        ];
        let a = parse_attribute_lines(&lines);
        assert_eq!(a.get("тип одежды").map(String::as_str), Some("Верх"));
        assert_eq!(
            a.get("происхождение").map(String::as_str),
            Some("Кейс Летний пропуск 2024")
        );
    }

    #[test]
    fn tuning_level_with_ocr_lookalikes() {
        assert_eq!(parse_tuning_level("4 ур."), Some(4));
        assert_eq!(parse_tuning_level("* 4yp."), Some(4));
        assert_eq!(parse_tuning_level("© Зур."), Some(3));
        assert_eq!(parse_tuning_level("Оур."), Some(0));
        assert_eq!(parse_tuning_level("1yp."), Some(1));
        assert_eq!(parse_tuning_level("пусто"), None);
    }
}
