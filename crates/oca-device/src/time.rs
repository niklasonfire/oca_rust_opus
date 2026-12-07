//! Injected monotonic time.

use core::fmt;

/// A monotonic timestamp in milliseconds.
///
/// # Why time is a parameter and never a call
///
/// `oca-device` is `no_std` and has no clock: there is no `Instant::now()` on a bare-metal
/// target, and reaching for one would drag `std` into a crate that ADR-0001 keeps below
/// the transport boundary. Every entry point that needs to know the time takes one of
/// these instead, so the runtime is a pure function of `(state, input, now)` — which is
/// also what makes the keep-alive state machine testable without sleeping.
///
/// The epoch is arbitrary; only differences matter, and they saturate rather than wrap, so
/// a caller that hands back a stale timestamp cannot make the runtime misbehave.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Millis(pub u64);

impl Millis {
    /// The zero instant.
    pub const ZERO: Millis = Millis(0);

    /// Creates a timestamp from a raw millisecond count.
    #[must_use]
    pub const fn new(value: u64) -> Millis {
        Millis(value)
    }

    /// The raw millisecond count.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Milliseconds elapsed since `earlier`, saturating at zero if time went backwards.
    #[must_use]
    pub const fn since(self, earlier: Millis) -> u64 {
        self.0.saturating_sub(earlier.0)
    }

    /// This instant advanced by `millis`, saturating at [`u64::MAX`].
    #[must_use]
    pub const fn plus(self, millis: u64) -> Millis {
        Millis(self.0.saturating_add(millis))
    }
}

impl From<u64> for Millis {
    fn from(value: u64) -> Self {
        Millis(value)
    }
}

impl fmt::Debug for Millis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ms", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_saturate_in_both_directions() {
        assert_eq!(Millis::new(1500).since(Millis::new(500)), 1000);
        assert_eq!(Millis::new(500).since(Millis::new(1500)), 0);
        assert_eq!(Millis::new(u64::MAX).plus(10), Millis::new(u64::MAX));
        assert_eq!(Millis::from(7).get(), 7);
        assert_eq!(Millis::ZERO, Millis::default());
    }
}
