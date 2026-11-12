//! When to compact the context (§3.4).

/// `min(window * 3/4, boundary)`: compact before the window fills, and before crossing the price
/// tier boundary if the model has one.
pub fn compact_at(window_tokens: u64, price_tier_boundary: Option<u64>) -> u64 {
    let w = (u128::from(window_tokens) * 3 / 4) as u64;
    price_tier_boundary.map_or(w, |b| w.min(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_smaller_threshold() {
        assert_eq!(compact_at(200_000, None), 150_000);
        assert_eq!(compact_at(1_000_000, Some(200_000)), 200_000);
        assert_eq!(compact_at(100_000, Some(200_000)), 75_000);
        assert_eq!(compact_at(0, Some(5)), 0);
        assert_eq!(
            compact_at(u64::MAX, None),
            (u128::from(u64::MAX) * 3 / 4) as u64
        );
    }
}
