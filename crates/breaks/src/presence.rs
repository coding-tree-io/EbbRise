//! Whether the user is at the PC (ADR 0003, decision 1), from plain values the caller reads.

/// With no input and no media, the user still counts as present (dozing) up to this long.
pub const DOZING_MS: i64 = 10 * 60_000;
/// With media playing or a full-screen app in front, the user counts as present (watching)
/// up to this long after the last input.
pub const WATCHING_MS: i64 = 45 * 60_000;

/// The user is away: the screen is locked, or the time since the last input (`idle`) is
/// over [`DOZING_MS`], or over [`WATCHING_MS`] while `watching`.
pub fn is_away(idle: i64, watching: bool, locked: bool) -> bool {
    let limit = if watching { WATCHING_MS } else { DOZING_MS };
    locked || idle > limit
}

/// Whether the media and full-screen state can change the answer at this idle time, so the
/// caller asks for it only then.
pub fn watching_matters(idle: i64) -> bool {
    idle > DOZING_MS && idle <= WATCHING_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dozing_lasts_ten_minutes_and_watching_forty_five() {
        assert!(!is_away(DOZING_MS, false, false), "dozing");
        assert!(is_away(DOZING_MS + 1, false, false), "away");
        assert!(!is_away(DOZING_MS + 1, true, false), "watching");
        assert!(
            is_away(WATCHING_MS + 1, true, false),
            "asleep with a video on"
        );
        assert!(is_away(0, false, true), "locked");
        assert!(!watching_matters(DOZING_MS) && watching_matters(WATCHING_MS));
    }
}
