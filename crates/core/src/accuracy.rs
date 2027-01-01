/// Earned and possible hit weight, without rounding. Empty submissions
/// have no ratio. Each caller decides how to handle missing judgements.
pub fn hit_ratio(
    mode: i64,
    c300: i64,
    c100: i64,
    c50: i64,
    miss: i64,
    katu: i64,
    geki: i64,
) -> Option<(i64, i64)> {
    let hits = c300 + c100 + c50;
    let (earned, possible) = match mode {
        1 => (2 * c300 + c100, 2 * (c300 + c100 + miss)),
        2 => (hits, hits + katu + miss),
        3 => (
            300 * (geki + c300) + 200 * katu + 100 * c100 + 50 * c50,
            300 * (hits + geki + katu + miss),
        ),
        _ => (300 * c300 + 100 * c100 + 50 * c50, 300 * (hits + miss)),
    };
    (possible > 0).then_some((earned, possible))
}

#[cfg(test)]
mod tests {
    use super::hit_ratio;
    #[test]
    fn weights_and_empty_hits() {
        for (mode, expected) in [(0, (450, 1200)), (1, (3, 6)), (2, (3, 5)), (3, (950, 1800))] {
            assert_eq!(hit_ratio(mode, 1, 1, 1, 1, 1, 1), Some(expected));
            assert_eq!(hit_ratio(mode, 0, 0, 0, 0, 0, 0), None);
        }
    }
}
