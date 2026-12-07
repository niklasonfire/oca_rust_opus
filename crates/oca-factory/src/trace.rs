//! The **golden trace**: what a device said to a controller, in a form two runs can be
//! compared with.
//!
//! # Why a trace and not the oracle's own output
//!
//! AES70.js's `tests/device.js` is the acceptance oracle, and its output is one line per
//! test: `OK` or `failed`. That is enough to gate a release and useless for locating a
//! behaviour change — "PropertyChanges failed" names a test, not a command. Worse, the
//! oracle exits 0 either way (`scripts/run-conformance.sh` exists to grep for that).
//!
//! A [`TraceRecorder`] is installed on the device as a
//! [`CommandObserver`](oca_device::CommandObserver) instead, so the trace is produced by
//! the device under test rather than by the controller watching it. It names the **first
//! command whose answers changed**, which is the one worth debugging. ADR-0008 records the
//! decision.
//!
//! # The equivalence criterion
//!
//! Two traces are equivalent when, **keyed on `(session, ONo, MethodID)`, the answers to that
//! key form the same multiset on both sides.** An answer is the command's status together
//! with every PDU it provoked, and those PDUs are themselves compared order-insensitively.
//! Ordering *between* commands is not part of the criterion.
//!
//! That rule is not a convenience. It was measured: the host build is deterministic and the
//! oracle is not. `Locking` and `PropertyChanges` both extend `ObjectTest`, which fans one
//! async task out per discovered object and awaits them with `Promise.all`, so the order in
//! which the **Controller** emits commands — and hence which handle each command is given —
//! is decided by the Node event loop. Eleven of fourteen control sessions are byte-identical
//! across runs; three are permutations of each other. The decision to judge equivalence as a
//! multiset was taken on issue #6; `docs/dev/golden-trace.md` carries the evidence.
//!
//! # What is normalised away, and why each rule exists
//!
//! Four differences between two honest runs are legal, so all four are removed:
//!
//! * **Keep-alive PDUs are dropped.** They come from a timer, not from the controller's
//!   script; a host loop and an RTOS will not emit the same number of them.
//! * **Whole PDUs are compared, never TCP segments.** The oracle re-runs every test through
//!   a proxy that splits writes at random byte offsets, so a segment boundary carries no
//!   information. The framer already provides the PDU boundary.
//! * **Wall-clock durations never enter the trace.** Nothing here records a time.
//! * **The handle is blanked.** The handle is chosen by the controller and handed out in
//!   emission order, so under a permuted emission order the same command gets a different
//!   one. It is masked in the `cmd` line and inside the response PDU, and nowhere else — a
//!   response is otherwise recorded whole, length, status and every parameter byte included.
//!   That the device echoes the handle it was given is a wire obligation, and it stays
//!   covered where it can be checked deterministically: `crates/oca-device`'s dispatch tests
//!   and `crates/oca-codec`'s response encoding.
//!
//! Session identity is deliberately *not* normalised:
//! [`open_session`](oca_device::Device::open_session) counts up and the oracle's tests connect
//! in a fixed order, so a mismatch there is a finding rather than noise. Nor is the notified
//! session on a fanned-out notification: a notification delivered to the wrong controller must
//! stay visible.
//!
//! # The canonical form
//!
//! [`TraceRecorder::render`] emits records in a canonical order — by key, then by the record's
//! own text — rather than in emission order. Sorting a multiset and comparing element-wise
//! *is* multiset comparison, so the rendered file is byte-reproducible across runs and a plain
//! `diff` says the same thing [`first_mismatch`] does.
//!
//! A record is one command and the PDUs it provoked:
//!
//! ```text
//! cmd session=1 ono=4097 method=4.2 status=Ok
//! ntf session=2 3b000400000019050001…
//! rsp session=1 3b00040000001003........…
//! ```
//!
//! The runtime raises a command's notifications *during* dispatch and answers it *after*, so
//! the raw hook order is `notification…`, `dispatched`, `response`; the recorder files each
//! PDU under the command it belongs to. A notification raised outside any dispatch —
//! [`Device::notify`](oca_device::Device::notify) on a device that changes its own state — has
//! no command to attach to, and forms a keyless record of its own.

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;

use oca_device::oca_codec::{MessageType, Ocp1Command};
use oca_device::oca_core::{Outcome, SessionId};
use oca_device::oca_types::OcaStatus;
use oca_device::CommandObserver;

/// Offset of `PduType` within an OCP.1 PDU: `SyncVal` ‖ `ProtocolVersion` ‖ `PduSize`.
const PDU_TYPE_OFFSET: usize = 1 + 2 + 4;

/// Where the `Handle` sits in a response PDU: the 10-byte PDU header, then `Ocp1Response`'s
/// own `ResponseSize`. The runtime encodes one response per PDU (`PduRef::single`), so this
/// is the only handle a `rsp` line can carry.
const RESPONSE_HANDLE: Range<usize> = 14..18;

/// What a blanked handle looks like: four bytes' worth of hex, none of it hex.
const BLANK_HANDLE: &str = "........";

/// How many differing answers a [`Mismatch`] prints per side before summarising the rest.
const ANSWERS_SHOWN: usize = 3;

/// The identity a command is compared under: which connection asked, of which object, for
/// which method.
///
/// Everything the device chooses — status, response bytes, notifications — is the *answer*
/// to this key. Everything the controller chooses — the handle, and the order it asks in —
/// is not part of it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct CommandKey {
    /// The session the command arrived on. `open_session` counts up, so this is stable.
    pub session: u32,
    /// The target **ONo**.
    pub ono: u32,
    /// The MethodID's `DefLevel`.
    pub def_level: u16,
    /// The MethodID's index.
    pub index: u16,
}

impl fmt::Display for CommandKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "session={} ono={} method={}.{}",
            self.session, self.ono, self.def_level, self.index
        )
    }
}

/// One command and everything the device said because of it.
///
/// `key` is `None` for PDUs the device emitted outside any dispatch, which have no command
/// to be the answer to.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Record {
    key: Option<CommandKey>,
    /// The status the response carried, absent on a keyless record.
    status: Option<String>,
    /// The provoked PDUs, one `tag session=N hex` line each.
    pdus: Vec<String>,
}

impl Record {
    /// The record's answer: everything but the key, canonically ordered.
    ///
    /// This is the value compared as a multiset element, and the value a [`Mismatch`] prints.
    fn answer(&self) -> String {
        let mut pdus = self.pdus.clone();
        pdus.sort();
        let mut out = String::new();
        if let Some(status) = &self.status {
            out.push_str("status=");
            out.push_str(status);
            out.push('\n');
        }
        for pdu in pdus {
            out.push_str(&pdu);
            out.push('\n');
        }
        out
    }

    /// The record as it appears in a rendered trace: the `cmd` line, then its PDUs.
    fn block(&self) -> String {
        let mut out = String::new();
        if let Some(key) = self.key {
            let status = self.status.as_deref().unwrap_or("?");
            // `write!` into a `String` is infallible; the `Result` is an artefact of the trait.
            let _unused = writeln!(out, "cmd {key} status={status}");
        }
        let mut pdus = self.pdus.clone();
        pdus.sort();
        for pdu in pdus {
            out.push_str(&pdu);
            out.push('\n');
        }
        out
    }
}

/// Records every command a controller sent and every PDU the device sent back.
///
/// Install it with [`with_observed_device`](crate::with_observed_device), run whatever
/// controller you are tracing against the device, then call [`TraceRecorder::render`].
///
/// # Example
///
/// ```
/// use oca_factory::{with_observed_device, DeviceSpec, TraceRecorder};
///
/// let spec = DeviceSpec::from_yaml_str("objects: []").expect("valid description");
/// let recorder = TraceRecorder::new();
/// with_observed_device(&spec, Some(&recorder), |_device| {}).expect("buildable device");
///
/// // Nothing was fed to the device, so it said nothing.
/// assert_eq!(recorder.render(), "");
/// ```
#[derive(Debug, Default)]
pub struct TraceRecorder {
    // `CommandObserver` hands out `&self` and `oca-net` wants the observer behind an `Arc`
    // shared with the acceptor thread, so the interior mutability has to be the `Sync` kind
    // even though every call in practice arrives on the device thread.
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// Finished records, in the order the device produced them.
    records: Vec<Record>,
    /// PDU lines raised by the dispatch currently in flight, waiting for the command they
    /// are the answer to.
    pending: Vec<String>,
}

impl TraceRecorder {
    /// A recorder with an empty trace.
    #[must_use]
    pub fn new() -> TraceRecorder {
        TraceRecorder::default()
    }

    /// The trace so far, normalised and in canonical order, one record per `cmd` line.
    ///
    /// Non-destructive: a recorder can be rendered while the device it observes is still
    /// running, which is what makes a trace useful after a run that hung.
    #[must_use]
    pub fn render(&self) -> String {
        let state = self.lock();
        let mut records = state.records.clone();
        if !state.pending.is_empty() {
            records.push(Record {
                key: None,
                status: None,
                pdus: state.pending.clone(),
            });
        }
        render(&records)
    }

    /// Writes [`TraceRecorder::render`]'s output to `path`.
    ///
    /// # Errors
    ///
    /// Whatever [`std::fs::write`] reports.
    pub fn write_to(&self, path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::write(path, self.render())
    }

    /// Records one dispatched command, opening the record its PDUs belong to.
    ///
    /// The plain-value counterpart of [`CommandObserver::dispatched`], for a device that
    /// cannot hand over an `Ocp1Command` because it is not in this process — the `oca-ffi`
    /// build reports its commands over a C callback, and a host logs them as text. There is
    /// one normaliser and this is its entry point; a second implementation would be a second
    /// set of rules to keep in step.
    pub fn record_command(
        &self,
        session: u32,
        ono: u32,
        def_level: u16,
        index: u16,
        status: OcaStatus,
    ) {
        let key = CommandKey {
            session,
            ono,
            def_level,
            index,
        };
        let mut state = self.lock();
        let pdus = std::mem::take(&mut state.pending);
        state.records.push(Record {
            key: Some(key),
            status: Some(format!("{status:?}")),
            pdus,
        });
    }

    /// Records one outbound PDU, whole, against the command it answers.
    ///
    /// The plain-value counterpart of [`CommandObserver::transmitted`]. **KeepAlive** PDUs
    /// are dropped here, so a caller may pass every PDU the device emitted without
    /// filtering — which is what makes a host's log of its own transmit callback a faithful
    /// input.
    pub fn record_pdu(&self, session: u32, pdu: &[u8]) {
        let kind = pdu
            .get(PDU_TYPE_OFFSET)
            .copied()
            .and_then(MessageType::from_u8);
        let tag = match kind {
            // Timer-driven, and the one thing two conformant builds will never agree on.
            Some(MessageType::KeepAlive) => return,
            Some(MessageType::Response) => "rsp",
            Some(MessageType::Notification1 | MessageType::Notification2) => "ntf",
            // A device does not send commands and a PDU it cannot classify is malformed.
            // Recording either is how a divergence stays visible instead of being dropped
            // by the normaliser that was supposed to make it comparable.
            _ => "pdu",
        };
        let line = render_pdu(tag, SessionId::new(session), pdu);

        let mut state = self.lock();
        if tag == "rsp" {
            // The response is emitted after the command was dispatched, so it belongs to
            // the record that was just opened. Anything else arrives during dispatch,
            // before there is one.
            match state.records.last_mut() {
                Some(record) => record.pdus.push(line),
                None => state.pending.push(line),
            }
        } else {
            state.pending.push(line);
        }
    }

    /// The state, with a poisoned lock treated as usable.
    ///
    /// A poisoned mutex here means an observer call panicked mid-record, which takes the
    /// device down anyway (`CommandObserver`'s contract). Losing the rest of the trace on
    /// top of that helps nobody, and the worst case is one malformed line.
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl CommandObserver for TraceRecorder {
    fn dispatched(&self, session: SessionId, command: &Ocp1Command<'_>, outcome: Outcome) {
        self.record_command(
            session.get(),
            command.target.get(),
            command.method.def_level,
            command.method.index,
            outcome.status,
        );
    }

    fn transmitted(&self, session: SessionId, pdu: &[u8]) {
        self.record_pdu(session.get(), pdu);
    }
}

/// A line of a raw event log that is not one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RawTraceError {
    /// One-based line number.
    pub line: usize,
    /// What the line said.
    pub text: String,
    /// Why it was rejected.
    pub reason: &'static str,
}

impl fmt::Display for RawTraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}: {:?}", self.line, self.reason, self.text)
    }
}

impl std::error::Error for RawTraceError {}

/// Normalises a **raw event log** into a trace this module's rules can compare.
///
/// # Why a raw log exists at all
///
/// A `TraceRecorder` needs the device in the same process. The `oca-ffi` build's device is
/// behind a C ABI, and on the target it will be behind a serial console as well, so the
/// events have to leave the device as text and be normalised afterwards. The host logs the
/// two streams it already has — the commands `oca_trace` reports and the PDUs
/// `oca_transmit_fn` hands it, in call order, because the runtime tees the observer
/// immediately before the transport — and this turns them into the same canonical trace an
/// in-process recorder would have produced. That keeps the normalisation rules in one
/// implementation instead of two.
///
/// # The format
///
/// One event per line; blank lines and `#` comments are ignored.
///
/// ```text
/// cmd 7 4099 4 24 0            # session, ONo, DefLevel, index, OcaStatus
/// pdu 7 3b0004000000130300…    # session, the whole PDU in hex
/// ```
///
/// # Errors
///
/// [`RawTraceError`] naming the first line that is neither of those.
pub fn replay_raw(raw: &str) -> Result<String, RawTraceError> {
    let recorder = TraceRecorder::new();

    for (offset, text) in raw.lines().enumerate() {
        let line = offset + 1;
        let text = text.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let bad = |reason| RawTraceError {
            line,
            text: text.to_owned(),
            reason,
        };
        let mut fields = text.split_whitespace();
        match fields.next() {
            Some("cmd") => {
                let mut number = || fields.next().ok_or_else(|| bad("cmd wants five fields"));
                let session = number()?.parse().map_err(|_| bad("bad session"))?;
                let ono = number()?.parse().map_err(|_| bad("bad ONo"))?;
                let def_level = number()?.parse().map_err(|_| bad("bad DefLevel"))?;
                let index = number()?.parse().map_err(|_| bad("bad method index"))?;
                let status: u8 = number()?.parse().map_err(|_| bad("bad status"))?;
                let status = OcaStatus::from_u8(status).ok_or_else(|| bad("undefined status"))?;
                recorder.record_command(session, ono, def_level, index, status);
            }
            Some("pdu") => {
                let session = fields
                    .next()
                    .ok_or_else(|| bad("pdu wants a session"))?
                    .parse()
                    .map_err(|_| bad("bad session"))?;
                let hex = fields.next().ok_or_else(|| bad("pdu wants bytes"))?;
                recorder.record_pdu(session, &unhex(hex).ok_or_else(|| bad("bad hex"))?);
            }
            _ => return Err(bad("expected a `cmd` or `pdu` line")),
        }
    }

    Ok(recorder.render())
}

/// Lower- or upper-case hex, as bytes. `None` for an odd length or a non-hex digit.
fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let bytes = text.as_bytes();
    (0..bytes.len() / 2)
        .map(|at| {
            let pair = text.get(at * 2..at * 2 + 2)?;
            u8::from_str_radix(pair, 16).ok()
        })
        .collect()
}

/// One PDU as a trace line, with a response's controller-chosen handle blanked out.
fn render_pdu(tag: &str, session: SessionId, pdu: &[u8]) -> String {
    let mut line = String::with_capacity(24 + pdu.len() * 2);
    // `write!` into a `String` is infallible; the `Result` is an artefact of the trait.
    let _unused = write!(line, "{tag} session={} ", session.get());

    let handle = (tag == "rsp")
        .then(|| pdu.get(RESPONSE_HANDLE))
        .flatten()
        .map(|_| RESPONSE_HANDLE);
    match handle {
        Some(range) => {
            push_hex(&mut line, pdu.get(..range.start).unwrap_or_default());
            line.push_str(BLANK_HANDLE);
            push_hex(&mut line, pdu.get(range.end..).unwrap_or_default());
        }
        None => push_hex(&mut line, pdu),
    }
    line
}

/// Appends `bytes` as lower-case hex.
fn push_hex(out: &mut String, bytes: &[u8]) {
    for byte in bytes {
        // `write!` into a `String` is infallible; the `Result` is an artefact of the trait.
        let _unused = write!(out, "{byte:02x}");
    }
}

/// Records in canonical order: by key, then by the record's own text.
fn render(records: &[Record]) -> String {
    let mut blocks: Vec<(Option<CommandKey>, String)> =
        records.iter().map(|r| (r.key, r.block())).collect();
    // `Option`'s ordering puts the keyless records — PDUs raised outside any dispatch —
    // first, which is where a reader looks for them anyway.
    blocks.sort();

    let mut out = String::new();
    for (_, block) in blocks {
        out.push_str(&block);
    }
    out
}

/// One key whose answers are not the same on both sides.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Mismatch {
    /// The command that was answered differently, or `None` for PDUs raised outside any
    /// command.
    pub key: Option<CommandKey>,
    /// How many times the key was commanded in each trace.
    pub counts: (usize, usize),
    /// Answers the reference trace has that the trace under test does not.
    pub missing: Vec<String>,
    /// Answers the trace under test has that the reference trace does not.
    pub unexpected: Vec<String>,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.key {
            Some(key) => writeln!(f, "first command answered differently: {key}")?,
            None => writeln!(f, "PDUs raised outside any command differ:")?,
        }
        let (expected, actual) = self.counts;
        writeln!(
            f,
            "  commanded {expected}× in the reference trace, {actual}× in the trace under test"
        )?;
        write_answers(f, "  only in the reference trace:", &self.missing)?;
        write_answers(f, "  only in the trace under test:", &self.unexpected)
    }
}

/// Prints up to [`ANSWERS_SHOWN`] answers under `heading`, indented, and counts the rest.
fn write_answers(f: &mut fmt::Formatter<'_>, heading: &str, answers: &[String]) -> fmt::Result {
    if answers.is_empty() {
        return Ok(());
    }
    writeln!(f, "{heading}")?;
    for answer in answers.iter().take(ANSWERS_SHOWN) {
        for line in answer.lines() {
            writeln!(f, "    {line}")?;
        }
    }
    if let Some(rest) = answers.len().checked_sub(ANSWERS_SHOWN).filter(|n| *n > 0) {
        writeln!(f, "    … and {rest} more")?;
    }
    Ok(())
}

/// The first key whose answers differ between `expected` and `actual`, or `None` if the two
/// traces are equivalent.
///
/// Equivalence is the multiset rule this module documents: commands are keyed on
/// `(session, ONo, MethodID)`, the answers under a key are compared as a multiset, and the
/// PDUs within one answer are compared order-insensitively. *First* means lowest key —
/// earliest session, then lowest **ONo**, then lowest MethodID — because ordering between
/// commands is no longer part of the criterion and so cannot supply a "first".
#[must_use]
pub fn first_mismatch(expected: &str, actual: &str) -> Option<Mismatch> {
    let expected = group(&parse(expected));
    let actual = group(&parse(actual));

    // `BTreeMap` iterates in key order, so the union does too and "first" is well defined.
    let keys: std::collections::BTreeSet<Option<CommandKey>> =
        expected.keys().chain(actual.keys()).copied().collect();

    for key in keys {
        let none = Vec::new();
        let left = expected.get(&key).unwrap_or(&none);
        let right = actual.get(&key).unwrap_or(&none);
        if left == right {
            continue;
        }
        return Some(Mismatch {
            key,
            counts: (left.len(), right.len()),
            missing: difference(left, right),
            unexpected: difference(right, left),
        });
    }
    None
}

/// How many commands a trace records.
#[must_use]
pub fn command_count(trace: &str) -> usize {
    parse(trace).iter().filter(|r| r.key.is_some()).count()
}

/// The elements of `left` that `right` does not have, counting multiplicity.
fn difference(left: &[String], right: &[String]) -> Vec<String> {
    let mut remaining: Vec<&String> = right.iter().collect();
    let mut out = Vec::new();
    for item in left {
        match remaining.iter().position(|other| *other == item) {
            Some(at) => {
                remaining.swap_remove(at);
            }
            None => out.push(item.clone()),
        }
    }
    out
}

/// Every record grouped under its key, each group's answers sorted so two groups compare as
/// multisets.
fn group(records: &[Record]) -> BTreeMap<Option<CommandKey>, Vec<String>> {
    let mut out: BTreeMap<Option<CommandKey>, Vec<String>> = BTreeMap::new();
    for record in records {
        out.entry(record.key).or_default().push(record.answer());
    }
    for answers in out.values_mut() {
        answers.sort();
    }
    out
}

/// Reads a rendered trace back into records.
///
/// Accepts emission order as readily as canonical order: a `cmd` line opens a record and
/// every PDU line after it belongs to that record. A `cmd` line that does not parse becomes
/// a keyless record carrying the raw line, so a malformed trace mismatches loudly instead of
/// being silently dropped by the comparison.
fn parse(trace: &str) -> Vec<Record> {
    let mut records: Vec<Record> = Vec::new();
    let mut orphans: Vec<String> = Vec::new();

    for line in trace.lines() {
        if line.is_empty() {
            continue;
        }
        if line.starts_with("cmd ") {
            match parse_command(line) {
                Some((key, status)) => records.push(Record {
                    key: Some(key),
                    status: Some(status),
                    pdus: Vec::new(),
                }),
                None => orphans.push(line.to_owned()),
            }
            continue;
        }
        match records.last_mut() {
            Some(record) => record.pdus.push(line.to_owned()),
            None => orphans.push(line.to_owned()),
        }
    }

    if !orphans.is_empty() {
        records.push(Record {
            key: None,
            status: None,
            pdus: orphans,
        });
    }
    records
}

/// `cmd session=1 ono=4097 method=4.2 status=Ok` into its key and status.
fn parse_command(line: &str) -> Option<(CommandKey, String)> {
    let mut session = None;
    let mut ono = None;
    let mut method = None;
    let mut status = None;

    for field in line.split_whitespace().skip(1) {
        let (name, value) = field.split_once('=')?;
        match name {
            "session" => session = value.parse().ok(),
            "ono" => ono = value.parse().ok(),
            "method" => {
                let (level, index) = value.split_once('.')?;
                method = Some((level.parse().ok()?, index.parse().ok()?));
            }
            "status" => status = Some(value.to_owned()),
            // An unknown field is a trace from another version of this tool. Ignoring it
            // keeps the key comparable; a real difference still shows up in the answer.
            _ => {}
        }
    }

    let (def_level, index) = method?;
    Some((
        CommandKey {
            session: session?,
            ono: ono?,
            def_level,
            index,
        },
        status?,
    ))
}
