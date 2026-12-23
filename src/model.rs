use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Category {
    Clothing,
    Realty,
    Vehicle,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Clothing => "clothing",
            Category::Realty => "realty",
            Category::Vehicle => "vehicle",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "clothing" => Some(Category::Clothing),
            "realty" => Some(Category::Realty),
            "vehicle" => Some(Category::Vehicle),
            _ => None,
        }
    }
}

/// Характеристики предмета (тип, происхождение, тюнинг и т.д.).
/// BTreeMap даёт стабильный порядок: одинаковый набор — одинаковый ключ.
pub type Attributes = BTreeMap<String, String>;

/// Одно наблюдение объявления. `listing_id` — уникальный ID объявления на маркетплейсе.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub listing_id: u64,
    pub category: Category,
    pub title: String,
    pub attributes: Attributes,
    pub price: u64,
    pub expires_at: Option<i64>,
    pub seen_at: i64,
}
