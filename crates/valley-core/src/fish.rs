//! Exact integer fish capacity and hourly logistic growth ported from
//! `archive/ts-browser-life19:src/valley/fish.ts`.

/// JS `Number.MAX_SAFE_INTEGER` parity ceiling (`2^53 - 1`) kept from Life 19.
const MAX_SAFE_CAPACITY_SCALED: i128 = 9_007_199_254_740_991;

/// Fish population ledger for a single water body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FishStock {
    pub body_id: i32,
    pub capacity: i64,
    pub stock: i64,
    pub remainder: i128,
    pub grown: i64,
    pub caught: i64,
}

/// Result of one logistic growth period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FishGrowthResult {
    pub grown: i64,
    pub remainder: i128,
}

/// Computes a water body's carrying capacity in kcal.
/// Returns `Ok(0)` when `area_m2 < minimum_area_m2`, or `Err` if outside safe bounds.
pub fn fish_capacity(
    area_m2: i64,
    minimum_area_m2: i64,
    kg_per_hectare: i64,
    kcal_per_kg: i64,
) -> Result<i64, String> {
    if area_m2 < 0 || kg_per_hectare < 0 || kcal_per_kg < 0 {
        return Err("fish capacity inputs must be non-negative".to_string());
    }
    if area_m2 < minimum_area_m2 {
        return Ok(0);
    }
    let numerator = i128::from(area_m2)
        .checked_mul(i128::from(kg_per_hectare))
        .and_then(|v| v.checked_mul(i128::from(kcal_per_kg)))
        .ok_or_else(|| "fish capacity multiplication overflow".to_string())?;
    let capacity = numerator / 10_000;
    let scaled = capacity
        .checked_mul(876_000)
        .ok_or_else(|| "fish capacity exceeds supported stock/remainder limits".to_string())?;
    if scaled > MAX_SAFE_CAPACITY_SCALED {
        return Err("fish capacity exceeds supported stock/remainder limits".to_string());
    }
    i64::try_from(capacity)
        .map_err(|_| "fish capacity exceeds supported stock/remainder limits".to_string())
}

/// Exact logistic growth using `i128` intermediate products so large populations stay exact.
pub fn fish_growth(
    capacity: i64,
    stock: i64,
    remainder: i128,
    percent_per_year: i64,
    periods_per_year: i64,
) -> FishGrowthResult {
    if capacity <= 0 || stock >= capacity || periods_per_year <= 0 || percent_per_year <= 0 {
        return FishGrowthResult {
            grown: 0,
            remainder: 0,
        };
    }
    let stock_clamped = stock.max(0);
    let cap = i128::from(capacity);
    let stk = i128::from(stock_clamped);
    let unit = 100i128 * i128::from(periods_per_year) * cap;
    let owed = remainder + i128::from(percent_per_year) * stk * (cap - stk);
    let room = i128::from(capacity - stock_clamped);
    let grown_raw = owed / unit;
    if grown_raw >= room {
        FishGrowthResult {
            grown: capacity - stock_clamped,
            remainder: 0,
        }
    } else {
        FishGrowthResult {
            grown: grown_raw as i64,
            remainder: owed % unit,
        }
    }
}

/// Hourly logistic growth default (`8_760` hours per year).
pub fn fish_growth_hourly(
    capacity: i64,
    stock: i64,
    remainder: i128,
    percent_per_year: i64,
) -> FishGrowthResult {
    fish_growth(capacity, stock, remainder, percent_per_year, 8_760)
}

/// Effective fishing kcal/hour scaled linearly by `stock / capacity`.
pub fn fish_rate(full_rate: i64, stock: i64, capacity: i64) -> i64 {
    if capacity <= 0 {
        0
    } else {
        ((i128::from(full_rate) * i128::from(stock)) / i128::from(capacity)) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_growth_matches_life19_reference() {
        let capacity = fish_capacity(1_000_000, 1_000, 100, 600).expect("valid capacity");
        assert_eq!(capacity, 6_000_000);
        let half = capacity / 2;
        let res = fish_growth_hourly(capacity, half, 0, 40);
        let unit = i128::from(capacity) * 876_000;
        let owed = 40i128 * i128::from(half) * i128::from(half);
        assert_eq!(res.grown, (owed / unit) as i64);
        assert_eq!(res.remainder, owed % unit);

        assert_eq!(
            fish_growth_hourly(0, 0, 0, 40),
            FishGrowthResult {
                grown: 0,
                remainder: 0
            }
        );
        assert_eq!(
            fish_growth_hourly(capacity, 0, 0, 40),
            FishGrowthResult {
                grown: 0,
                remainder: 0
            }
        );
        assert_eq!(fish_capacity(975, 1_000, 100, 600).expect("below min"), 0);
    }

    #[test]
    fn spreads_fish_growth_over_configured_periods() {
        assert_eq!(fish_growth(1_000, 500, 0, 20, 1).grown, 50);
        assert_eq!(fish_growth(1_000, 0, 0, 20, 90).grown, 0);
        assert_eq!(fish_rate(600, 3_000, 6_000), 300);
        assert_eq!(fish_rate(600, 3_000, 0), 0);
    }
}
