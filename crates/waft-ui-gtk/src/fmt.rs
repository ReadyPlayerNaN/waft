//! Shared duration/number formatting for Waft UIs.

/// `3 h 25 min` / `25 min` / `0 min` from TOTAL MINUTES. Single source
/// of truth for the human duration format used across the settings app
/// and the activity viewer.
pub fn duration_hm(total_minutes: i64) -> String {
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_hm_formats_hours_and_minutes() {
        assert_eq!(duration_hm(0), "0 min");
        assert_eq!(duration_hm(25), "25 min");
        assert_eq!(duration_hm(85), "1 h 25 min");
        assert_eq!(duration_hm(120), "2 h 0 min");
    }
}
