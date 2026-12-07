//! The OCP.1 heartbeat: [`KeepAliveConfig`] and the per-session [`KeepAlive`] state
//! machine.
//!
//! # The handshake is a hard gate
//!
//! AES70 Explorer opens a connection, sends `KeepAlive(1 s)`, and then **sends nothing at
//! all** until a keep-alive PDU comes back the other way: `AWML/src/backends/aes70.js`
//! awaits `connection.wait_for_keepalive(1)`, which resolves only on the `'keepalive'`
//! event (`AES70.js/src/controller/client_connection.js:323-347`). A device that treats
//! the heartbeat as a background timer, and only starts it once commands begin arriving,
//! deadlocks with a controller that is waiting for exactly that heartbeat — and reports
//! nothing at all, which is why this is the first thing the runtime gets right.
//!
//! So [`KeepAlive::note_peer`] arms an *immediate* reply, and the pump sends it before it
//! looks at anything else in the stream.
//!
//! # Two encodings, discriminated only by length
//!
//! AES70-3 §6.2.5.1: *"Devices shall distinguish between Option 1 and Option 2 by testing
//! message length."* `PduSize` 11 carries a `u16` of **seconds**, `PduSize` 13 a `u32` of
//! **milliseconds**, and there is no unit flag anywhere. Decoding is
//! [`Ocp1KeepAlive`]'s job; this module only decides which form to *write*, and picks the
//! one AES70.js picks (`src/OCP1/keepalive.js:29-44`): seconds when the interval is a whole
//! number of them, milliseconds otherwise.
//!
//! # Liveness
//!
//! AES70.js drops a peer after three missed intervals
//! (`connection.js:173-188`: `rx_idle_time() > t * 3`) and heartbeats when it has been
//! silent for three quarters of one. Both halves are mirrored here, because AES70.js's own
//! `RemoteClose` conformance test asserts a device does the same
//! (`tests/device/keepalive.js:31-52`).

use core::fmt;

use oca_codec::Ocp1KeepAlive;

use crate::time::Millis;

/// Heartbeat policy for a control session.
///
/// The defaults are what AES70 Explorer negotiates in practice: a one-second interval and
/// a three-interval dead-peer timeout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeepAliveConfig {
    /// Interval announced, and used, until a peer announces one of its own.
    pub interval_ms: u32,
    /// Floor applied to a peer's announced interval.
    ///
    /// AES70.js kills a connection whose peer announces `time <= 0`
    /// (`client_connection.js:302-305`), so this must never be zero.
    pub min_interval_ms: u32,
    /// Ceiling applied to a peer's announced interval, so a peer cannot silence the
    /// device's own heartbeat by announcing an absurd one.
    pub max_interval_ms: u32,
    /// How many consecutive missed intervals mean the peer is gone. AES70's answer is 3.
    pub missed_intervals: u32,
}

impl KeepAliveConfig {
    /// The AES70 Explorer defaults: 1 s interval, clamped to 100 ms..=60 s, dead after 3
    /// missed intervals.
    pub const DEFAULT: KeepAliveConfig = KeepAliveConfig {
        interval_ms: 1_000,
        min_interval_ms: 100,
        max_interval_ms: 60_000,
        missed_intervals: 3,
    };

    /// Clamps `announced` into the configured range, falling back to
    /// [`KeepAliveConfig::interval_ms`] for a peer that announces zero.
    #[must_use]
    pub const fn clamp(&self, announced: u32) -> u32 {
        let floor = if self.min_interval_ms == 0 {
            1
        } else {
            self.min_interval_ms
        };
        if announced == 0 {
            return self.interval_ms;
        }
        if announced < floor {
            floor
        } else if announced > self.max_interval_ms {
            self.max_interval_ms
        } else {
            announced
        }
    }
}

impl Default for KeepAliveConfig {
    fn default() -> Self {
        KeepAliveConfig::DEFAULT
    }
}

/// One control session's heartbeat state.
///
/// Owned by a [`Session`](crate::Session); the pump drives it and never reads a clock.
#[derive(Clone, Copy)]
pub struct KeepAlive {
    config: KeepAliveConfig,
    interval_ms: u32,
    last_rx: Millis,
    /// `None` until the device has sent its first heartbeat, which is what makes one due
    /// immediately on a fresh connection.
    last_tx: Option<Millis>,
    /// Set by [`KeepAlive::note_peer`] and cleared by [`KeepAlive::note_tx`].
    reply_due: bool,
    peer_seen: bool,
}

impl KeepAlive {
    /// A fresh session's heartbeat state: nothing sent yet, so one is due at once.
    #[must_use]
    pub const fn new(config: KeepAliveConfig, now: Millis) -> KeepAlive {
        KeepAlive {
            interval_ms: config.interval_ms,
            config,
            last_rx: now,
            last_tx: None,
            reply_due: false,
            peer_seen: false,
        }
    }

    /// The policy this session was opened with.
    #[must_use]
    pub const fn config(&self) -> KeepAliveConfig {
        self.config
    }

    /// The negotiated interval: the peer's announced value, clamped, or the configured
    /// default until the peer announces one.
    #[must_use]
    pub const fn interval_ms(&self) -> u32 {
        self.interval_ms
    }

    /// Returns `true` once a keep-alive has been received from the peer.
    #[must_use]
    pub const fn peer_seen(&self) -> bool {
        self.peer_seen
    }

    /// How long the device waits between its own heartbeats: three quarters of the
    /// negotiated interval, as AES70.js does, and never zero.
    #[must_use]
    pub const fn heartbeat_period_ms(&self) -> u32 {
        let period = self.interval_ms / 4 * 3;
        if period == 0 {
            1
        } else {
            period
        }
    }

    /// Records that *something* arrived from the peer.
    ///
    /// Any traffic counts as liveness, not only keep-alives — AES70.js updates
    /// `last_rx_time` on every byte received (`connection.js:95`).
    pub const fn note_rx(&mut self, now: Millis) {
        self.last_rx = now;
    }

    /// Records the peer's keep-alive: adopts its interval and arms an immediate reply.
    pub const fn note_peer(&mut self, announced_ms: u32, now: Millis) {
        self.interval_ms = self.config.clamp(announced_ms);
        self.last_rx = now;
        self.peer_seen = true;
        self.reply_due = true;
    }

    /// Records that the device sent a keep-alive.
    pub const fn note_tx(&mut self, now: Millis) {
        self.last_tx = Some(now);
        self.reply_due = false;
    }

    /// Returns `true` if the device owes the peer a keep-alive right now.
    ///
    /// True in three cases: a reply is armed by [`KeepAlive::note_peer`], nothing has been
    /// sent yet on this connection, or the heartbeat period has elapsed.
    #[must_use]
    pub const fn heartbeat_due(&self, now: Millis) -> bool {
        if self.reply_due {
            return true;
        }
        match self.last_tx {
            None => true,
            Some(last) => now.since(last) >= self.heartbeat_period_ms() as u64,
        }
    }

    /// Returns `true` once the peer has been silent for
    /// [`missed_intervals`](KeepAliveConfig::missed_intervals) whole intervals.
    #[must_use]
    pub const fn peer_is_dead(&self, now: Millis) -> bool {
        let window = self.interval_ms as u64 * self.config.missed_intervals as u64;
        window != 0 && now.since(self.last_rx) > window
    }

    /// The keep-alive message to send: the negotiated interval, in whichever of the two
    /// encodings AES70.js would choose for it.
    #[must_use]
    pub const fn message(&self) -> Ocp1KeepAlive {
        Ocp1KeepAlive::from_millis(self.interval_ms)
    }
}

impl fmt::Debug for KeepAlive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeepAlive")
            .field("interval_ms", &self.interval_ms)
            .field("peer_seen", &self.peer_seen)
            .field("reply_due", &self.reply_due)
            .field("last_rx", &self.last_rx)
            .field("last_tx", &self.last_tx)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_session_owes_a_heartbeat_immediately() {
        let ka = KeepAlive::new(KeepAliveConfig::DEFAULT, Millis::new(10));
        assert!(ka.heartbeat_due(Millis::new(10)));
        assert!(!ka.peer_seen());
    }

    #[test]
    fn the_peers_keepalive_arms_an_immediate_reply() {
        let mut ka = KeepAlive::new(KeepAliveConfig::DEFAULT, Millis::ZERO);
        ka.note_tx(Millis::ZERO);
        assert!(!ka.heartbeat_due(Millis::new(1)));
        ka.note_peer(1_000, Millis::new(1));
        assert!(ka.heartbeat_due(Millis::new(1)));
        assert!(ka.peer_seen());
        assert_eq!(ka.interval_ms(), 1_000);
        assert_eq!(ka.message(), Ocp1KeepAlive::Seconds(1));
    }

    #[test]
    fn heartbeat_period_is_three_quarters_of_the_interval() {
        let mut ka = KeepAlive::new(KeepAliveConfig::DEFAULT, Millis::ZERO);
        ka.note_peer(1_000, Millis::ZERO);
        ka.note_tx(Millis::ZERO);
        assert_eq!(ka.heartbeat_period_ms(), 750);
        assert!(!ka.heartbeat_due(Millis::new(749)));
        assert!(ka.heartbeat_due(Millis::new(750)));
    }

    #[test]
    fn three_missed_intervals_kill_the_peer() {
        let mut ka = KeepAlive::new(KeepAliveConfig::DEFAULT, Millis::ZERO);
        ka.note_peer(1_000, Millis::ZERO);
        assert!(!ka.peer_is_dead(Millis::new(3_000)));
        assert!(ka.peer_is_dead(Millis::new(3_001)));
        ka.note_rx(Millis::new(3_001));
        assert!(!ka.peer_is_dead(Millis::new(3_001)));
    }

    #[test]
    fn an_absurd_announced_interval_is_clamped_and_zero_is_refused() {
        let config = KeepAliveConfig::DEFAULT;
        assert_eq!(config.clamp(0), 1_000);
        assert_eq!(config.clamp(1), 100);
        assert_eq!(config.clamp(u32::MAX), 60_000);
        assert_eq!(config.clamp(1_500), 1_500);

        let mut ka = KeepAlive::new(config, Millis::ZERO);
        ka.note_peer(0, Millis::ZERO);
        assert_eq!(ka.interval_ms(), 1_000);
        ka.note_peer(1_500, Millis::ZERO);
        assert_eq!(ka.message(), Ocp1KeepAlive::Milliseconds(1_500));
    }

    #[test]
    fn a_zero_floor_config_still_never_announces_zero() {
        let config = KeepAliveConfig {
            min_interval_ms: 0,
            ..KeepAliveConfig::DEFAULT
        };
        assert_eq!(config.clamp(1), 1);
        let mut ka = KeepAlive::new(config, Millis::ZERO);
        ka.note_peer(1, Millis::ZERO);
        assert_eq!(ka.heartbeat_period_ms(), 1);
        assert_ne!(ka.message().as_millis(), 0);
    }
}
