//! Фильтр автомобилей по техническому тюнингу.
//! Порядок плиток «Технический тюнинг» на экране: двигатель, тормоза, КПП, турбо, прочее
//! (проверено по иконкам на скриншоте 1920×1080).
use crate::model::Attributes;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VehicleTuning {
    pub engine: Option<u8>,
    pub brakes: Option<u8>,
    pub transmission: Option<u8>,
    pub turbo: Option<u8>,
    pub other: Option<u8>,
}

fn level(v: Option<u8>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "?".to_string())
}

impl VehicleTuning {
    /// Строка для ключа сопоставления: разные наборы тюнинга дают разные ключи.
    pub fn key(&self) -> String {
        format!(
            "двигатель={};тормоза={};кпп={};турбо={};прочее={}",
            level(self.engine),
            level(self.brakes),
            level(self.transmission),
            level(self.turbo),
            level(self.other)
        )
    }

    /// Обратный разбор ключа из хранилища («двигатель=4;тормоза=3;…»).
    pub fn from_key(key: &str) -> Option<Self> {
        let mut t = Self::default();
        for part in key.split(';') {
            let (k, v) = part.split_once('=')?;
            let value = if v == "?" { None } else { Some(v.parse::<u8>().ok()?) };
            match k {
                "двигатель" => t.engine = value,
                "тормоза" => t.brakes = value,
                "кпп" => t.transmission = value,
                "турбо" => t.turbo = value,
                "прочее" => t.other = value,
                _ => return None,
            }
        }
        Some(t)
    }

    /// Все обязательные уровни (двигатель, КПП, турбо) известны.
    pub fn required_known(&self) -> bool {
        self.engine.is_some() && self.transmission.is_some() && self.turbo.is_some()
    }

    /// Атрибуты для хранилища (ключ «тюнинг» используется в identity).
    pub fn to_attributes(&self) -> Attributes {
        let mut a = Attributes::new();
        a.insert("тюнинг".to_string(), self.key());
        a
    }
}

/// Требования к автомобилю. Уровень тормозов в правилах не участвует.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuningRule {
    pub engine: u8,
    pub transmission: u8,
    pub turbo: u8,
}

impl Default for TuningRule {
    fn default() -> Self {
        Self { engine: 4, transmission: 3, turbo: 1 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    /// Все обязательные параметры подтверждены и соответствуют правилу.
    Eligible,
    /// Хотя бы один подтверждённый параметр не соответствует правилу.
    Excluded(Vec<String>),
    /// Совпадений нет, но часть обязательных параметров OCR не определил.
    NeedsReview(Vec<String>),
}

/// Двигатель, КПП и турбо обязательны. Известное несоответствие исключает автомобиль
/// сразу. Неизвестный обязательный параметр отправляет его на ручную проверку.
pub fn evaluate(t: &VehicleTuning, rule: &TuningRule) -> Eligibility {
    let required = [
        ("двигатель", t.engine, rule.engine),
        ("КПП", t.transmission, rule.transmission),
        ("турбо", t.turbo, rule.turbo),
    ];
    let mut mismatches = Vec::new();
    let mut unknown = Vec::new();
    for (name, actual, wanted) in required {
        match actual {
            Some(v) if v != wanted => {
                mismatches.push(format!("{name}: {v} ур., нужно {wanted}"));
            }
            Some(_) => {}
            None => unknown.push(format!("{name}: уровень не распознан")),
        }
    }
    if !mismatches.is_empty() {
        Eligibility::Excluded(mismatches)
    } else if !unknown.is_empty() {
        Eligibility::NeedsReview(unknown)
    } else {
        Eligibility::Eligible
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full(engine: u8, brakes: u8, transmission: u8, turbo: u8) -> VehicleTuning {
        VehicleTuning {
            engine: Some(engine),
            brakes: Some(brakes),
            transmission: Some(transmission),
            turbo: Some(turbo),
            other: Some(0),
        }
    }

    #[test]
    fn exact_match_is_eligible_regardless_of_brakes() {
        let rule = TuningRule::default();
        assert_eq!(evaluate(&full(4, 3, 3, 1), &rule), Eligibility::Eligible);
        assert_eq!(evaluate(&full(4, 0, 3, 1), &rule), Eligibility::Eligible);
        assert_eq!(evaluate(&full(4, 5, 3, 1), &rule), Eligibility::Eligible);
    }

    #[test]
    fn wrong_engine_excludes() {
        let rule = TuningRule::default();
        assert!(matches!(evaluate(&full(3, 3, 3, 1), &rule), Eligibility::Excluded(_)));
    }

    #[test]
    fn wrong_transmission_or_turbo_excludes() {
        let rule = TuningRule::default();
        assert!(matches!(evaluate(&full(4, 3, 2, 1), &rule), Eligibility::Excluded(_)));
        assert!(matches!(evaluate(&full(4, 3, 3, 0), &rule), Eligibility::Excluded(_)));
    }

    #[test]
    fn known_mismatch_wins_over_unknown() {
        let rule = TuningRule::default();
        let t = VehicleTuning { engine: Some(2), transmission: None, turbo: Some(1), ..full(0, 0, 0, 0) };
        assert!(matches!(evaluate(&t, &rule), Eligibility::Excluded(_)));
    }

    #[test]
    fn unknown_required_part_goes_to_review() {
        let rule = TuningRule::default();
        let t = VehicleTuning { transmission: None, ..full(4, 3, 3, 1) };
        assert!(matches!(evaluate(&t, &rule), Eligibility::NeedsReview(_)));
    }

    #[test]
    fn brakes_unknown_does_not_block() {
        let rule = TuningRule::default();
        let t = VehicleTuning { brakes: None, ..full(4, 3, 3, 1) };
        assert_eq!(evaluate(&t, &rule), Eligibility::Eligible);
    }

    #[test]
    fn key_round_trip() {
        let t = full(4, 3, 3, 1);
        assert_eq!(VehicleTuning::from_key(&t.key()), Some(t));
    }

    #[test]
    fn key_round_trip_with_unknown() {
        let t = VehicleTuning { brakes: None, ..full(4, 3, 3, 1) };
        assert_eq!(VehicleTuning::from_key(&t.key()), Some(t));
    }

    #[test]
    fn key_distinguishes_tunings() {
        assert_ne!(full(4, 3, 3, 1).key(), full(4, 2, 3, 1).key());
    }
}
