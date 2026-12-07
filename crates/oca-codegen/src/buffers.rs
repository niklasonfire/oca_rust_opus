//! How big the two buffers have to be, as a function of how many objects the device has.
//!
//! ADR-0007's whole point: `RECOMMENDED_SESSION_BUFFER` is 65 536 because that is
//! *AES70.js's own batching cap* — the largest message a controller can build, not one it
//! was seen to build. Four sessions at that size cost 256 KiB, which is not a reasonable
//! ask of an MCU that also has a product to run.
//!
//! The batch is not arbitrary, though, and that is what makes a smaller number defensible
//! rather than optimistic. AES70.js sends whatever its event loop queued in one turn, and
//! it queues work *per object in the tree*. The session buffer grows to the
//! batching cap plus margin. The device buffer grows with the largest response.
//!
//! Every constant below traces to the capture in `docs/spec/controller-expectations.md`.
//! They are **empirical, not normative** — ADR-0008's largest-`PduSize` counter is what
//! keeps them honest against a real tree, and it is the thing to look at before trusting
//! them on new hardware.

use oca_factory::BufferOverrides;

use crate::error::{BufferKind, CodegenError};

/// Commands a controller sends before it reaches the tree at all: the managers at
/// ONo 1…13.
const MANAGER_PROBES: usize = 13;
/// Commands a controller sends per object it opens. The capture shows roughly nine.
const PROBES_PER_OBJECT: usize = 9;
/// Bytes one command occupies inside a batched PDU: about 22, from `type=1 count=2 size=54`.
const BYTES_PER_COMMAND: usize = 22;
/// The OCP.1 PDU header the batch is wrapped in.
const PDU_HEADER: usize = 10;
/// AES70.js's default maximum batch size, including OCP.1 framing. A larger
/// individual command or Controller with a different cap needs a YAML override.
const CONTROLLER_BATCH_BYTES: usize = 65_536;
/// Bytes one `OcaBlockMember` occupies in `GetMembersRecursive`'s response:
/// `4 + 2 + (2 × ClassID depth) + 2 + 4`, under 32 for every class this factory builds.
const MEMBER_BYTES: usize = 32;
/// The `u16` element count that precedes an `OcaList` on the wire.
const LIST_PREFIX: usize = 2;
/// `DeviceBuffers::split` gives the parameter region three eighths of the device buffer,
/// and the parameter region is the one `GetMembersRecursive` fills.
const PARAMETER_SHARE_NUMERATOR: usize = 3;
/// See [`PARAMETER_SHARE_NUMERATOR`].
const PARAMETER_SHARE_DENOMINATOR: usize = 8;
/// Headroom over the computed worst case. A too-small buffer does not overflow — nothing
/// allocates, so an over-long `PduSize` is reported as terminal and costs one closed
/// socket — but an *honest* controller whose legal batch does not fit kills its own
/// session with no clue on its side, which is the failure this factor exists to avoid.
const SAFETY: usize = 2;
/// Both sizes are rounded up to a multiple of this, so a one-object change does not move
/// a linker map by an odd number of bytes.
const GRANULARITY: usize = 512;
/// No derived buffer is smaller than this, whatever the arithmetic says. A device buffer
/// this size splits into regions that clear every `MIN_*_BUFFER` floor in `oca-device`.
const FLOOR: usize = 1_024;

/// The largest `PduSize` a **Controller** may send before the framing buffer's margin is
/// gone.
///
/// [`SAFETY`] doubles the computed worst-case batch, so a buffer that has not been forced is
/// twice the largest PDU this model expects. That factor is the whole defence against the
/// model being wrong — the constants above are one capture's, and a controller that batches
/// more per object, or a class whose commands are longer, moves the real number without
/// moving the derivation. So the factor is also the gate: a run whose largest observed
/// `PduSize` exceeds this budget has spent the margin, and ADR-0008 asks for exactly that —
/// *fail if the margin against the generated `SESSION_BUFFER` falls below ~50 %*.
///
/// Computed from the **emitted** size rather than the derived one, so a description that
/// forced its buffer down is judged against the buffer it actually has.
#[must_use]
pub const fn pdu_budget(session_buffer: usize) -> usize {
    session_buffer / SAFETY
}

/// The two buffer sizes a device of a given object count needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DerivedBuffers {
    /// Bytes one session's framing buffer needs, replacing
    /// `oca_device::RECOMMENDED_SESSION_BUFFER` on a target.
    pub session: usize,
    /// Bytes the device's shared marshalling storage needs, replacing
    /// `oca_device::RECOMMENDED_DEVICE_BUFFER` on a target.
    pub device: usize,
}

/// What the buffer constants will actually say, and whether the YAML forced them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedBuffers {
    /// The sizes the object count implies, before any override.
    pub derived: DerivedBuffers,
    /// `SESSION_BUFFER`, override applied.
    pub session: usize,
    /// `DEVICE_BUFFER`, override applied.
    pub device: usize,
    /// Whether `session` is below [`DerivedBuffers::session`].
    pub session_forced: bool,
    /// Whether `device` is below [`DerivedBuffers::device`].
    pub device_forced: bool,
}

/// The sizes `count` objects imply.
///
/// `count` is the whole device, the AES70 conformance floor included — i.e.
/// [`DeviceSpec::object_count`](oca_factory::DeviceSpec::object_count).
#[must_use]
pub fn derive(count: usize) -> DerivedBuffers {
    let commands = MANAGER_PROBES.saturating_add(PROBES_PER_OBJECT.saturating_mul(count));
    let batch = PDU_HEADER
        .saturating_add(BYTES_PER_COMMAND.saturating_mul(commands))
        .min(CONTROLLER_BATCH_BYTES);

    // `GetMembersRecursive` returns the whole tree in one response. Size the
    // parameter region for it, then scale up to the buffer `DeviceBuffers::split`
    // carves it out of.
    let members = LIST_PREFIX.saturating_add(MEMBER_BYTES.saturating_mul(count));
    let device = members
        .saturating_mul(PARAMETER_SHARE_DENOMINATOR)
        .div_ceil(PARAMETER_SHARE_NUMERATOR);

    DerivedBuffers {
        session: round_up(batch.saturating_mul(SAFETY)),
        device: round_up(device.saturating_mul(SAFETY)),
    }
}

/// Applies the description's `buffers:` block to the derived sizes.
///
/// # Errors
///
/// [`CodegenError::UndersizedBuffer`] if a stated size is below the derived one and the
/// description does not carry the acknowledgement key. That is a build failure by design:
/// the number is a promise about what a controller can send, and an author who means to
/// break it has to say so in the file where the next reader will see it.
pub fn resolve(count: usize, overrides: &BufferOverrides) -> Result<ResolvedBuffers, CodegenError> {
    resolve_for_tree(count, 0, overrides)
}

pub(crate) fn resolve_for_tree(
    count: usize,
    text_bytes: usize,
    overrides: &BufferOverrides,
) -> Result<ResolvedBuffers, CodegenError> {
    let mut derived = derive(count);
    if text_bytes != 0 {
        // Session PDU header, command prefix, and OcaString character count.
        let command = PDU_HEADER + 17 + 2 + text_bytes;
        derived.session = derived.session.max(round_up(command * SAFETY));
        // OcaString count, PropertyID, and ChangeType must all fit the event region.
        derived.device = derived.device.max(round_up((text_bytes + 7) * 8));
    }
    let session = apply(
        BufferKind::Session,
        count,
        overrides.session,
        derived.session,
        overrides.accept_undersized,
    )?;
    let device = apply(
        BufferKind::Device,
        count,
        overrides.device,
        derived.device,
        overrides.accept_undersized,
    )?;
    Ok(ResolvedBuffers {
        derived,
        session: session.0,
        device: device.0,
        session_forced: session.1,
        device_forced: device.1,
    })
}

/// One buffer's stated size against its derived one: the size to emit, and whether it was
/// forced.
fn apply(
    kind: BufferKind,
    objects: usize,
    stated: Option<usize>,
    derived: usize,
    accepted: bool,
) -> Result<(usize, bool), CodegenError> {
    let Some(stated) = stated else {
        return Ok((derived, false));
    };
    if stated >= derived {
        return Ok((stated, false));
    }
    if accepted {
        return Ok((stated, true));
    }
    Err(CodegenError::UndersizedBuffer {
        kind,
        stated,
        derived,
        objects,
    })
}

/// Rounds `bytes` up to the next multiple of [`GRANULARITY`], never below [`FLOOR`].
fn round_up(bytes: usize) -> usize {
    bytes
        .div_ceil(GRANULARITY)
        .saturating_mul(GRANULARITY)
        .max(FLOOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_conformance_floor_still_gets_the_minimum() {
        assert_eq!(derive(3).device, FLOOR);
    }

    #[test]
    fn the_session_buffer_grows_with_the_tree() {
        assert!(derive(50).session > derive(11).session);
    }

    #[test]
    fn large_trees_keep_the_full_aes70_js_batch_with_safety_margin() {
        let buffers = derive(3003);
        assert_eq!(buffers.session, 131_072);
        assert_eq!(pdu_budget(buffers.session), 65_536);

        let larger = BufferOverrides {
            session: Some(262_144),
            ..BufferOverrides::default()
        };
        assert_eq!(resolve(3003, &larger).unwrap().session, 262_144);

        let smaller = BufferOverrides {
            session: Some(65_536),
            ..BufferOverrides::default()
        };
        assert!(resolve(3003, &smaller).is_err());
        let forced = BufferOverrides {
            accept_undersized: true,
            ..smaller
        };
        assert!(resolve(3003, &forced).unwrap().session_forced);
    }

    #[test]
    fn every_derived_size_is_a_whole_number_of_granules() {
        let derived = derive(11);
        assert_eq!(
            (derived.session % GRANULARITY, derived.device % GRANULARITY),
            (0, 0)
        );
    }

    #[test]
    fn the_pdu_budget_is_the_safety_factor_read_from_the_other_end() {
        let session = derive(11).session;

        assert_eq!(pdu_budget(session).saturating_mul(SAFETY), session);
    }

    #[test]
    fn a_forced_buffer_is_judged_against_the_buffer_it_actually_has() {
        let overrides = BufferOverrides {
            session: Some(1024),
            accept_undersized: true,
            ..BufferOverrides::default()
        };
        let resolved = resolve(11, &overrides).expect("the acknowledgement key was given");

        assert_eq!(pdu_budget(resolved.session), 512);
    }

    #[test]
    fn an_override_at_or_above_the_derived_size_is_not_forced() {
        let overrides = BufferOverrides {
            session: Some(derive(11).session + GRANULARITY),
            ..BufferOverrides::default()
        };
        let resolved = resolve(11, &overrides).expect("a larger buffer needs no acknowledgement");
        assert!(!resolved.session_forced);
    }

    #[test]
    fn an_undersized_override_without_the_key_is_refused() {
        let overrides = BufferOverrides {
            session: Some(64),
            ..BufferOverrides::default()
        };
        assert!(resolve(11, &overrides).is_err());
    }

    #[test]
    fn an_undersized_override_with_the_key_is_forced() {
        let overrides = BufferOverrides {
            session: Some(64),
            accept_undersized: true,
            ..BufferOverrides::default()
        };
        let resolved = resolve(11, &overrides).expect("the acknowledgement key was given");
        assert_eq!((resolved.session, resolved.session_forced), (64, true));
    }
}
