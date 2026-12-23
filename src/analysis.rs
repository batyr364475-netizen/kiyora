use crate::model::Category;

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub count: usize,
    pub mean: f64,
    pub median: f64,
    pub min: u64,
    pub max: u64,
}

/// Базовая статистика по ценам. None, если данных нет.
pub fn summarize(prices: &[u64]) -> Option<Summary> {
    if prices.is_empty() {
        return None;
    }
    let mut v = prices.to_vec();
    v.sort_unstable();
    let n = v.len();
    let sum: u128 = v.iter().map(|&p| p as u128).sum();
    let median = if n % 2 == 1 {
        v[n / 2] as f64
    } else {
        (v[n / 2 - 1] + v[n / 2]) as f64 / 2.0
    };
    Some(Summary {
        count: n,
        mean: sum as f64 / n as f64,
        median,
        min: v[0],
        max: v[n - 1],
    })
}

fn quantile(sorted: &[u64], q: f64) -> f64 {
    let pos = q * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] as f64 * (1.0 - frac) + sorted[hi] as f64 * frac
}

/// Удаляет аномалии методом IQR (1.5 × IQR). При выборке меньше 4 значений ничего не удаляет.
pub fn remove_outliers(prices: &[u64]) -> Vec<u64> {
    if prices.len() < 4 {
        return prices.to_vec();
    }
    let mut v = prices.to_vec();
    v.sort_unstable();
    let q1 = quantile(&v, 0.25);
    let q3 = quantile(&v, 0.75);
    let iqr = q3 - q1;
    let lo = q1 - 1.5 * iqr;
    let hi = q3 + 1.5 * iqr;
    v.into_iter()
        .filter(|&p| (p as f64) >= lo && (p as f64) <= hi)
        .collect()
}

/// Коэффициент вариации (стандартное отклонение / среднее).
pub fn coefficient_of_variation(prices: &[u64]) -> f64 {
    let Some(s) = summarize(prices) else {
        return 0.0;
    };
    if s.mean == 0.0 {
        return 0.0;
    }
    let var = prices
        .iter()
        .map(|&p| {
            let d = p as f64 - s.mean;
            d * d
        })
        .sum::<f64>()
        / prices.len() as f64;
    var.sqrt() / s.mean
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiquidityInput {
    /// Число проверенных активных объявлений по предмету.
    pub active_listings: usize,
    /// Число объявлений в предыдущем периоде, если известно.
    pub listings_prev: Option<usize>,
    /// Коэффициент вариации цен.
    pub price_cv: f64,
    /// Продано за 30 дней. None — история продаж недоступна.
    pub sales_30d: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// Оценка по истории продаж.
    SalesHistory,
    /// Эвристика по активным объявлениям (не подтверждённые продажи).
    ListingsOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Liquidity {
    pub score: u8,
    pub basis: Basis,
}

/// Ликвидность 0..=100. Продажи, если известны, имеют наибольший вес.
pub fn liquidity(input: &LiquidityInput) -> Liquidity {
    let basis = if input.sales_30d.is_some() {
        Basis::SalesHistory
    } else {
        Basis::ListingsOnly
    };

    if input.active_listings == 0 && input.sales_30d.unwrap_or(0) == 0 {
        return Liquidity { score: 0, basis };
    }

    let activity = ((input.active_listings as f64 + 1.0).log10() / 2.0).min(1.0);
    let consistency = 1.0 - input.price_cv.clamp(0.0, 1.0);
    let trend = match input.listings_prev {
        Some(prev) if prev > 0 => {
            let change = (input.active_listings as f64 - prev as f64) / prev as f64;
            (0.5 - change / 2.0).clamp(0.0, 1.0)
        }
        _ => 0.5,
    };

    let score = match input.sales_30d {
        Some(sales) => {
            let sales_component = (sales as f64 / 20.0).min(1.0);
            0.25 * activity + 0.15 * consistency + 0.10 * trend + 0.50 * sales_component
        }
        None => 0.50 * activity + 0.30 * consistency + 0.20 * trend,
    };

    Liquidity {
        score: (score * 100.0).round().clamp(0.0, 100.0) as u8,
        basis,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Зелёный: выгодное предложение.
    Good,
    /// Жёлтый: сомнительное предложение.
    Doubtful,
    /// Красный: невыгодное предложение.
    Bad,
}

/// Вердикт по отклонению от медианы (в процентах) и ликвидности.
pub fn classify(deviation_percent: f64, liquidity_score: u8) -> Verdict {
    const STRONG_DISCOUNT: f64 = -15.0;
    const MILD_DISCOUNT: f64 = -5.0;
    const MIN_LIQUIDITY_FOR_GOOD: u8 = 40;

    if deviation_percent <= STRONG_DISCOUNT {
        if liquidity_score >= MIN_LIQUIDITY_FOR_GOOD {
            Verdict::Good
        } else {
            Verdict::Doubtful
        }
    } else if deviation_percent <= MILD_DISCOUNT {
        Verdict::Doubtful
    } else {
        Verdict::Bad
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Assessment {
    pub summary: Summary,
    /// Отклонение цены объявления от медианы, в процентах.
    pub deviation_percent: f64,
    pub liquidity: Liquidity,
    pub verdict: Verdict,
}

/// Оценка объявления относительно проверенной истории аналогов.
pub fn assess(price: u64, history: &[u64], liquidity_input: &LiquidityInput) -> Option<Assessment> {
    let clean = remove_outliers(history);
    let summary = summarize(&clean)?;
    let deviation_percent = (price as f64 - summary.median) / summary.median * 100.0;
    let liquidity = liquidity(liquidity_input);
    let verdict = classify(deviation_percent, liquidity.score);
    Some(Assessment {
        summary,
        deviation_percent,
        liquidity,
        verdict,
    })
}

/// По ТЗ ликвидность считается только для одежды и аксессуаров.
pub fn requires_liquidity(category: Category) -> bool {
    matches!(category, Category::Clothing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(listings: usize, cv: f64, sales: Option<u32>) -> LiquidityInput {
        LiquidityInput {
            active_listings: listings,
            listings_prev: None,
            price_cv: cv,
            sales_30d: sales,
        }
    }

    #[test]
    fn summary_median_odd_and_even() {
        assert_eq!(summarize(&[100, 200, 300]).unwrap().median, 200.0);
        assert_eq!(summarize(&[100, 200, 300, 400]).unwrap().median, 250.0);
    }

    #[test]
    fn removes_obvious_outlier() {
        let cleaned = remove_outliers(&[100, 101, 102, 103, 500]);
        assert!(!cleaned.contains(&500));
        assert_eq!(cleaned.len(), 4);
    }

    #[test]
    fn small_sample_is_not_filtered() {
        assert_eq!(remove_outliers(&[100, 500]), vec![100, 500]);
    }

    #[test]
    fn more_listings_and_stable_prices_give_higher_liquidity() {
        let high = liquidity(&input(60, 0.05, None)).score;
        let low = liquidity(&input(2, 0.6, None)).score;
        assert!(high > low, "high={high} low={low}");
    }

    #[test]
    fn listings_only_basis_is_reported() {
        assert_eq!(liquidity(&input(10, 0.1, None)).basis, Basis::ListingsOnly);
        assert_eq!(liquidity(&input(10, 0.1, Some(5))).basis, Basis::SalesHistory);
    }

    #[test]
    fn classify_thresholds() {
        assert_eq!(classify(-20.0, 60), Verdict::Good);
        assert_eq!(classify(-20.0, 10), Verdict::Doubtful);
        assert_eq!(classify(-8.0, 80), Verdict::Doubtful);
        assert_eq!(classify(2.0, 80), Verdict::Bad);
    }

    #[test]
    fn assess_detects_underpriced_listing() {
        let history = [500_000, 510_000, 490_000, 505_000, 495_000];
        let a = assess(280_000, &history, &input(5, 0.05, None)).unwrap();
        assert!(a.deviation_percent < -40.0);
        assert_eq!(a.verdict, Verdict::Good);
    }
}
