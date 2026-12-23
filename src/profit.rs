/// Комиссия маркетплейса при успешной продаже любой вещи (одежда, аксессуары,
/// недвижимость, транспорт). Фиксирована и применяется автоматически.
pub const MARKETPLACE_FEE_RATE: f64 = 0.03;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ProfitError {
    #[error("цена покупки должна быть больше нуля")]
    InvalidBuyPrice,
    #[error("комиссия должна быть в диапазоне [0, 1)")]
    InvalidFee,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Trade {
    pub buy_price: u64,
    pub sell_price: u64,
    /// Комиссия в долях (0.10 = 10%). По умолчанию 0, пока не подтверждено.
    pub fee_rate: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TradeResult {
    pub fee: f64,
    pub net_profit: f64,
    /// Рентабельность относительно цены покупки, в процентах.
    pub roi_percent: f64,
    /// Минимальная цена продажи для выхода в ноль.
    pub breakeven_sell: f64,
}

impl Trade {
    /// Сделка с комиссией маркетплейса 3%. Комиссия не может быть задана отдельно.
    pub fn marketplace(buy_price: u64, sell_price: u64) -> Self {
        Self { buy_price, sell_price, fee_rate: MARKETPLACE_FEE_RATE }
    }
}

/// Чистая прибыль = Цена продажи × 0.97 − Цена покупки (комиссия вычитается один раз).
pub fn evaluate(trade: &Trade) -> Result<TradeResult, ProfitError> {
    if trade.buy_price == 0 {
        return Err(ProfitError::InvalidBuyPrice);
    }
    if !(0.0..1.0).contains(&trade.fee_rate) {
        return Err(ProfitError::InvalidFee);
    }
    let buy = trade.buy_price as f64;
    let sell = trade.sell_price as f64;
    let fee = sell * trade.fee_rate;
    let net_profit = sell - fee - buy;
    Ok(TradeResult {
        fee,
        net_profit,
        roi_percent: net_profit / buy * 100.0,
        breakeven_sell: buy / (1.0 - trade.fee_rate),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_fee_is_three_percent_of_sale() {
        let r = evaluate(&Trade::marketplace(280_000, 500_000)).unwrap();
        assert!((r.fee - 15_000.0).abs() < 1e-6);
    }

    #[test]
    fn net_profit_formula_single_fee() {
        // 500 000 × 0.97 − 280 000 = 205 000
        let r = evaluate(&Trade::marketplace(280_000, 500_000)).unwrap();
        assert!((r.net_profit - 205_000.0).abs() < 1e-6);
        assert!((r.net_profit - (500_000.0 * 0.97 - 280_000.0)).abs() < 1e-6);
    }

    #[test]
    fn roi_formula() {
        // 205 000 / 280 000 × 100 = 73.2142…
        let r = evaluate(&Trade::marketplace(280_000, 500_000)).unwrap();
        assert!((r.roi_percent - 205_000.0 / 280_000.0 * 100.0).abs() < 1e-9);
    }

    #[test]
    fn breakeven_is_buy_divided_by_097() {
        let r = evaluate(&Trade::marketplace(280_000, 0)).unwrap();
        assert!((r.breakeven_sell - 280_000.0 / 0.97).abs() < 1e-6);
        // при продаже по безубыточной цене чистая прибыль равна нулю
        let at_zero = evaluate(&Trade::marketplace(280_000, r.breakeven_sell.round() as u64)).unwrap();
        assert!(at_zero.net_profit.abs() < 1.0);
    }

    #[test]
    fn fee_not_subtracted_twice() {
        let r = evaluate(&Trade::marketplace(100_000, 200_000)).unwrap();
        // ровно 6 000 комиссии, а не 12 000
        assert!((r.fee - 6_000.0).abs() < 1e-6);
        assert!((r.net_profit - 94_000.0).abs() < 1e-6);
    }

    #[test]
    fn net_profit_with_fee() {
        let r = evaluate(&Trade {
            buy_price: 280_000,
            sell_price: 500_000,
            fee_rate: 0.10,
        })
        .unwrap();
        assert!((r.net_profit - 170_000.0).abs() < 1e-6);
        assert!((r.roi_percent - 60.714).abs() < 0.01);
    }

    #[test]
    fn breakeven_price() {
        let r = evaluate(&Trade {
            buy_price: 280_000,
            sell_price: 0,
            fee_rate: 0.10,
        })
        .unwrap();
        assert!((r.breakeven_sell - 311_111.11).abs() < 0.01);
    }

    #[test]
    fn rejects_zero_buy_price() {
        let err = evaluate(&Trade {
            buy_price: 0,
            sell_price: 100,
            fee_rate: 0.0,
        });
        assert_eq!(err, Err(ProfitError::InvalidBuyPrice));
    }
}
