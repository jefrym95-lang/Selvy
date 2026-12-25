/// Exact integer financial calculations for Indonesian Rupiah (IDR).
/// Tax and DP percentages are stored in basis points (bps):
///   0 bps    = 0.00%
///   1100 bps = 11.00%
///   1200 bps = 12.00%
///   3000 bps = 30.00%

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderFinancials {
    pub subtotal_amount: i64,
    pub tax_rate_bps: i32,
    pub tax_amount: i64,
    pub grand_total: i64,
    pub dp_percent_bps: i32,
    pub dp_amount: i64,
    pub total_cogs: i64,
    pub total_profit: i64,
}

/// Computes line total, line COGS, and line profit using half-up integer rounding.
pub fn compute_line_amounts(qty: f64, unit_price: i64, unit_cost: i64) -> (i64, i64, i64) {
    let line_total = (qty * unit_price as f64).round() as i64;
    let line_cogs = (qty * unit_cost as f64).round() as i64;
    let line_profit = line_total - line_cogs;
    (line_total, line_cogs, line_profit)
}

/// Applies basis points to an amount using half-up integer arithmetic (no floating-point drift).
pub fn apply_bps(amount: i64, bps: i32) -> i64 {
    if bps <= 0 || amount <= 0 {
        return 0;
    }
    let numerator = (amount as i128) * (bps as i128) + 5_000;
    (numerator / 10_000) as i64
}

/// Computes order-level totals including optional PPN (default 0) and optional DP (default 0).
/// If `explicit_dp_amount` is provided (> 0), it takes precedence over `dp_percent_bps`.
pub fn compute_order_financials(
    subtotal_amount: i64,
    total_cogs: i64,
    tax_rate_bps: i32,
    dp_percent_bps: i32,
    explicit_dp_amount: Option<i64>,
) -> OrderFinancials {
    let clamped_tax_bps = tax_rate_bps.clamp(0, 10_000);
    let clamped_dp_bps = dp_percent_bps.clamp(0, 10_000);

    let tax_amount = apply_bps(subtotal_amount, clamped_tax_bps);
    let grand_total = subtotal_amount + tax_amount;

    let dp_amount = match explicit_dp_amount {
        Some(amt) if amt > 0 => amt.min(grand_total),
        _ => apply_bps(grand_total, clamped_dp_bps),
    };

    // Profit is always net revenue (ex-PPN) minus exact COGS.
    let total_profit = subtotal_amount - total_cogs;

    OrderFinancials {
        subtotal_amount,
        tax_rate_bps: clamped_tax_bps,
        tax_amount,
        grand_total,
        dp_percent_bps: clamped_dp_bps,
        dp_amount,
        total_cogs,
        total_profit,
    }
}

/// Computes gross margin percentage (profit / revenue * 100.0). Returns 0.0 if revenue <= 0.
pub fn compute_margin_percent(revenue: i64, profit: i64) -> f64 {
    if revenue <= 0 {
        0.0
    } else {
        (profit as f64 / revenue as f64) * 100.0
    }
}

/// Computes Month-over-Month growth percentage. Returns None when previous period is 0.
pub fn compute_growth_percent(current: i64, previous: i64) -> Option<f64> {
    if previous == 0 {
        None
    } else {
        Some(((current - previous) as f64 / previous as f64) * 100.0)
    }
}

/// Formats an IDR integer with dot thousands separators, e.g. `Rp31.000.000` or `-Rp500.000`.
pub fn format_idr(amount: i64) -> String {
    let negative = amount < 0;
    let abs = amount.unsigned_abs();
    let s = abs.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 4);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    if negative {
        format!("-Rp{formatted}")
    } else {
        format!("Rp{formatted}")
    }
}

/// Formats basis points as a clean percentage string, e.g. `1100` -> `11%`, `1150` -> `11.5%`.
pub fn format_bps_percent(bps: i32) -> String {
    let whole = bps / 100;
    let frac = (bps % 100).abs();
    if frac == 0 {
        format!("{whole}%")
    } else if frac % 10 == 0 {
        format!("{whole}.{}%", frac / 10)
    } else {
        format!("{whole}.{frac:02}%")
    }
}

/// Parses a percentage string (e.g. "11", "11.5", "0") into basis points.
pub fn parse_percent_to_bps(input: &str) -> i32 {
    let cleaned = input.trim().replace(',', ".");
    let val: f64 = cleaned.parse().unwrap_or(0.0);
    (val * 100.0).round().clamp(0.0, 10_000.0) as i32
}

/// Resolves the selling price for a customer-product pair.
/// - If the customer has an explicit custom price, returns `(custom_price, true)`.
/// - Otherwise defaults to the highest price (`max(base_sell_price, highest_known_price)`), returning `(highest, false)`.
pub fn resolve_customer_product_price(
    base_sell_price: i64,
    highest_known_price: i64,
    customer_custom_price: Option<i64>,
) -> (i64, bool) {
    match customer_custom_price {
        Some(p) if p >= 0 => (p, true),
        _ => (base_sell_price.max(highest_known_price).max(0), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_zero_ppn_and_dp() {
        let fin = compute_order_financials(31_000_000, 29_450_000, 0, 0, None);
        assert_eq!(fin.tax_amount, 0);
        assert_eq!(fin.grand_total, 31_000_000);
        assert_eq!(fin.dp_amount, 0);
        assert_eq!(fin.total_profit, 1_550_000);
    }

    #[test]
    fn test_ppn_11_and_dp_30() {
        let fin = compute_order_financials(10_000_000, 8_000_000, 1100, 3000, None);
        assert_eq!(fin.tax_amount, 1_100_000);
        assert_eq!(fin.grand_total, 11_100_000);
        assert_eq!(fin.dp_amount, 3_330_000);
        assert_eq!(fin.total_profit, 2_000_000);
    }

    #[test]
    fn test_explicit_dp_overrides_percent() {
        let fin = compute_order_financials(10_000_000, 8_000_000, 0, 3000, Some(2_500_000));
        assert_eq!(fin.dp_amount, 2_500_000);
    }

    #[test]
    fn test_resolve_customer_product_price_defaults_to_highest() {
        // Without customer override -> always pick highest price
        assert_eq!(
            resolve_customer_product_price(5_000_000, 6_200_000, None),
            (6_200_000, false)
        );
        assert_eq!(
            resolve_customer_product_price(6_500_000, 6_200_000, None),
            (6_500_000, false)
        );
        // With customer override -> use customer's negotiated price
        assert_eq!(
            resolve_customer_product_price(6_500_000, 6_200_000, Some(5_800_000)),
            (5_800_000, true)
        );
    }

    #[test]
    fn test_format_idr() {
        assert_eq!(format_idr(0), "Rp0");
        assert_eq!(format_idr(31_000_000), "Rp31.000.000");
        assert_eq!(format_idr(-150_000), "-Rp150.000");
    }

    #[test]
    fn test_format_bps() {
        assert_eq!(format_bps_percent(0), "0%");
        assert_eq!(format_bps_percent(1100), "11%");
        assert_eq!(format_bps_percent(1150), "11.5%");
    }
}
