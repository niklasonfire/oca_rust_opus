//! "Did you mean...?" suggestions for typo'd class and property names.
//!
//! A plain Levenshtein edit distance over short, human-typed identifiers (class names,
//! property keys). Good enough to catch the overwhelmingly common case — a single typo,
//! transposition, or missing/extra character — without pulling in a fuzzy-matching crate
//! for a handful of comparisons against a list of at most a few dozen names.

/// Levenshtein edit distance between `a` and `b`, case-insensitively.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let (n, m) = (a.len(), b.len());
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur: Vec<usize> = vec![0; m + 1];
    for i in 1..=n {
        cur[0] = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        core::mem::swap(&mut prev, &mut cur);
    }
    prev[m]
}

/// Finds the closest match to `input` among `candidates`, if any is close enough to be
/// worth suggesting.
///
/// The threshold scales with the input's length so a two-letter typo doesn't suggest an
/// unrelated two-letter word, but a long, mostly-correct identifier still matches through
/// several wrong characters.
#[must_use]
pub fn did_you_mean<'a, I>(input: &str, candidates: I) -> Option<&'a str>
where
    I: IntoIterator<Item = &'a str>,
{
    let threshold = (input.chars().count() / 3).max(2);
    candidates
        .into_iter()
        .map(|candidate| (candidate, distance(input, candidate)))
        .filter(|(_, dist)| *dist <= threshold)
        .min_by_key(|(_, dist)| *dist)
        .map(|(candidate, _)| candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_the_closest_known_class() {
        let known = [
            "OcaBlock",
            "OcaSwitch",
            "OcaTemperatureSensor",
            "OcaDynamics",
        ];
        assert_eq!(did_you_mean("OcaSwich", known), Some("OcaSwitch"));
        assert_eq!(did_you_mean("ocaswitch", known), Some("OcaSwitch"));
        assert_eq!(did_you_mean("OcaBlok", known), Some("OcaBlock"));
    }

    #[test]
    fn refuses_to_suggest_something_unrelated() {
        let known = [
            "OcaBlock",
            "OcaSwitch",
            "OcaTemperatureSensor",
            "OcaDynamics",
        ];
        assert_eq!(did_you_mean("Zephyr", known), None);
    }

    #[test]
    fn suggests_the_closest_known_property() {
        let known = ["positions", "initial_position", "position_enabled"];
        assert_eq!(did_you_mean("postions", known), Some("positions"));
        assert_eq!(
            did_you_mean("initial_postion", known),
            Some("initial_position")
        );
    }
}
