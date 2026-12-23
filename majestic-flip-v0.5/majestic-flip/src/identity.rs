use crate::model::{Attributes, Category};
use crate::parse::normalize_name;

/// Характеристики, которые меняют цену. Одинаковое название без них не даёт
/// права сравнивать предметы: разные варианты получают разные ключи.
pub fn identity_keys(category: Category) -> &'static [&'static str] {
    match category {
        Category::Clothing => &["тип одежды", "происхождение"],
        Category::Realty => &["тип имущества", "район"],
        Category::Vehicle => &["тюнинг"],
    }
}

/// «Бэйтри-Каньон-роуд, 1204» → «Бэйтри-Каньон-роуд»: номер дома не влияет на класс объекта.
fn strip_house_number(value: &str) -> &str {
    match value.rsplit_once(',') {
        Some((head, tail))
            if !tail.trim().is_empty() && tail.trim().chars().all(|c| c.is_ascii_digit()) =>
        {
            head.trim()
        }
        _ => value.trim(),
    }
}

/// Для недвижимости номер («#1204») уникален у каждого объекта, поэтому в названии его убираем.
fn base_name(category: Category, title: &str) -> String {
    match category {
        Category::Realty => title
            .split_whitespace()
            .filter(|t| !t.starts_with('#') && !t.chars().all(|c| c.is_ascii_digit()))
            .collect::<Vec<_>>()
            .join(" "),
        _ => title.to_string(),
    }
}

/// Полный ключ сопоставления: название + характеристики, влияющие на цену.
/// Если характеристики неизвестны, на их месте стоит "?", и такой ключ не совпадёт
/// с полностью описанным предметом.
pub fn identity_key(category: Category, title: &str, attributes: &Attributes) -> String {
    let mut parts = vec![format!("name={}", normalize_name(&base_name(category, title)))];
    for &key in identity_keys(category) {
        let value = match attributes.get(key) {
            Some(v) if key == "район" => normalize_name(strip_house_number(v)),
            Some(v) => normalize_name(v),
            None => "?".to_string(),
        };
        parts.push(format!("{key}={value}"));
    }
    parts.join("|")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn attrs(pairs: &[(&str, &str)]) -> Attributes {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>()
    }

    #[test]
    fn different_colour_is_different_item() {
        let a = attrs(&[("тип одежды", "Верх"), ("происхождение", "Кейс Летний пропуск 2024")]);
        let k1 = identity_key(Category::Clothing, "Коричневая пижамная футболка", &a);
        let k2 = identity_key(Category::Clothing, "Зеленая пижамная футболка", &a);
        assert_ne!(k1, k2);
    }

    #[test]
    fn different_origin_is_different_item() {
        let a = attrs(&[("тип одежды", "Верх"), ("происхождение", "Кейс Летний пропуск 2024")]);
        let b = attrs(&[("тип одежды", "Верх"), ("происхождение", "Обычный магазин")]);
        assert_ne!(
            identity_key(Category::Clothing, "Футболка", &a),
            identity_key(Category::Clothing, "Футболка", &b)
        );
    }

    #[test]
    fn unknown_attributes_never_match_known_ones() {
        let known = attrs(&[("тип одежды", "Верх"), ("происхождение", "Кейс")]);
        let unknown = Attributes::new();
        assert_ne!(
            identity_key(Category::Clothing, "Футболка", &known),
            identity_key(Category::Clothing, "Футболка", &unknown)
        );
    }

    #[test]
    fn realty_number_does_not_split_class() {
        let a = attrs(&[("тип имущества", "Недвижимость"), ("район", "Бэйтри-Каньон-роуд, 1204")]);
        let b = attrs(&[("тип имущества", "Недвижимость"), ("район", "Бэйтри-Каньон-роуд, 325")]);
        assert_eq!(
            identity_key(Category::Realty, "Дом #1204", &a),
            identity_key(Category::Realty, "Дом #325", &b)
        );
    }

    #[test]
    fn realty_house_and_flat_are_different() {
        let a = attrs(&[("тип имущества", "Недвижимость"), ("район", "Бэйтри-Каньон-роуд, 1204")]);
        assert_ne!(
            identity_key(Category::Realty, "Дом #1204", &a),
            identity_key(Category::Realty, "Квартира #408", &a)
        );
    }
}
