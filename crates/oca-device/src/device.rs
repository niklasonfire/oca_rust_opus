//! The device runtime: [`Device`], its buffers, and the command pump.

use core::fmt;

use oca_classes::{OCA_BLOCK, OCA_DEVICE_MANAGER, OCA_SUBSCRIPTION_MANAGER};
use oca_codec::{
    CodecError, Encode, Message, MessageType, Ocp1Command, Ocp1Parameters, Ocp1Response, PduRef,
    SliceWriter,
};
use oca_core::{
    ClassDef, Completion, CompletionError, CompletionTicket, Dispatch, Node, ObjectTree, OcaObject,
    Outcome, PropertyChangeType, SessionId, Topology, TreeError,
};
use oca_types::{
    EventId, Handle, ONo, OcaStatus, PropertyId, ONO_DEVICE_MANAGER, ONO_ROOT_BLOCK,
    ONO_SUBSCRIPTION_MANAGER,
};

use crate::keepalive::KeepAlive;
use crate::notify::{Fanout, FanoutCounts};
use crate::registry::SubscriptionTable;
use crate::session::{Session, SessionStats};
use crate::time::Millis;
use crate::transport::Transmit;

/// Smallest useful `PropertyChanged` marshalling buffer.
pub const MIN_EVENT_BUFFER: usize = 64;
/// Smallest useful response-parameter buffer.
pub const MIN_PARAMETER_BUFFER: usize = 128;
/// Smallest useful outbound-PDU buffer.
pub const MIN_OUTBOUND_BUFFER: usize = 192;
/// A single buffer size that [`DeviceBuffers::split`] carves comfortable regions out of.
pub const RECOMMENDED_DEVICE_BUFFER: usize = 8_192;

/// The three scratch regions the runtime marshals through.
///
/// All caller-supplied: nothing in this crate allocates, and the largest response the
/// device can produce is an explicit decision rather than a heap's mood. They are separate
/// buffers rather than one because all three are live at once during a dispatch — a
/// setter writes its `PropertyChanged` payload into `events`, the fan-out encodes a
/// notification PDU out of it into `outbound`, and the method's own return values land in
/// `parameters` — and the borrow checker will not (and should not) let one buffer be three
/// things at the same time.
#[derive(Debug)]
pub struct DeviceBuffers<'a> {
    /// Response output parameters, written by method bodies.
    ///
    /// Must hold the largest single response the device can produce; the usual peak is
    /// `GetActionObjectsRecursive` on the root block, at roughly 20 bytes per object.
    pub parameters: &'a mut [u8],
    /// `PropertyChanged` payload marshalling, i.e.
    /// [`ObjectTree::dispatch`]'s `scratch`. See
    /// [`RECOMMENDED_EVENT_SCRATCH`](oca_core::RECOMMENDED_EVENT_SCRATCH).
    pub events: &'a mut [u8],
    /// Encoded outbound PDUs. Must exceed `parameters` by an `Ocp1Response` prefix, and
    /// `events` by an `Ocp1Notification2` prefix.
    pub outbound: &'a mut [u8],
}

impl<'a> DeviceBuffers<'a> {
    /// Carves one buffer into the three regions, in the proportions 1/8 events,
    /// 3/8 parameters, 1/2 outbound.
    ///
    /// Outbound is deliberately the largest: it has to hold whatever `parameters` holds
    /// plus a response header, or whatever `events` holds plus a notification header.
    ///
    /// # Errors
    ///
    /// [`DeviceError::BufferTooSmall`] if the result would violate any of
    /// [`MIN_EVENT_BUFFER`], [`MIN_PARAMETER_BUFFER`] or [`MIN_OUTBOUND_BUFFER`]. A
    /// buffer of [`RECOMMENDED_DEVICE_BUFFER`] bytes always succeeds.
    pub fn split(buffer: &'a mut [u8]) -> Result<DeviceBuffers<'a>, DeviceError> {
        let total = buffer.len();
        let events_len = total / 8;
        let outbound_len = total / 2;
        let parameters_len = total.saturating_sub(events_len + outbound_len);
        check_buffer("events", events_len, MIN_EVENT_BUFFER)?;
        check_buffer("parameters", parameters_len, MIN_PARAMETER_BUFFER)?;
        check_buffer("outbound", outbound_len, MIN_OUTBOUND_BUFFER)?;

        let (events, rest) = buffer.split_at_mut(events_len);
        let (parameters, outbound) = rest.split_at_mut(parameters_len);
        Ok(DeviceBuffers {
            parameters,
            events,
            outbound,
        })
    }

    fn validate(&self) -> Result<(), DeviceError> {
        check_buffer("events", self.events.len(), MIN_EVENT_BUFFER)?;
        check_buffer("parameters", self.parameters.len(), MIN_PARAMETER_BUFFER)?;
        check_buffer("outbound", self.outbound.len(), MIN_OUTBOUND_BUFFER)
    }
}

fn check_buffer(role: &'static str, actual: usize, needed: usize) -> Result<(), DeviceError> {
    if actual < needed {
        return Err(DeviceError::BufferTooSmall {
            role,
            needed,
            actual,
        });
    }
    Ok(())
}

/// Why a device could not be assembled.
///
/// Every variant is something a device would otherwise carry into production and discover
/// as a conformance-suite failure hours later, so construction refuses rather than warns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum DeviceError {
    /// The object tree could not be built. See [`TreeError`].
    Tree(TreeError),
    /// A mandatory object is absent from the tree.
    ///
    /// AES70-2 Table B.1's conformance floor is exactly three objects: `OcaDeviceManager`
    /// at 1, `OcaSubscriptionManager` at 4, and the root `OcaBlock` at 100.
    MissingObject {
        /// The reserved object number nothing occupies.
        ono: ONo,
        /// The class that belongs there.
        class: &'static str,
    },
    /// A reserved object number is occupied by the wrong class.
    WrongClass {
        /// The reserved object number.
        ono: ONo,
        /// The class AES70 requires there.
        expected: &'static str,
        /// The class found instead.
        found: &'static str,
    },
    /// One of the three scratch regions is too small to be usable.
    BufferTooSmall {
        /// Which region: `"parameters"`, `"events"` or `"outbound"`.
        role: &'static str,
        /// The minimum.
        needed: usize,
        /// What was supplied.
        actual: usize,
    },
}

impl From<TreeError> for DeviceError {
    fn from(error: TreeError) -> Self {
        DeviceError::Tree(error)
    }
}

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeviceError::Tree(error) => fmt::Display::fmt(error, f),
            DeviceError::MissingObject { ono, class } => {
                write!(f, "no {class} at its reserved object number {ono}")
            }
            DeviceError::WrongClass {
                ono,
                expected,
                found,
            } => write!(
                f,
                "object number {ono} is reserved for {expected} but holds a {found}"
            ),
            DeviceError::BufferTooSmall {
                role,
                needed,
                actual,
            } => write!(
                f,
                "the {role} buffer is {actual} bytes; at least {needed} are needed"
            ),
        }
    }
}

impl core::error::Error for DeviceError {}

/// What the transport should do with a connection after an operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Disposition {
    /// Keep the connection open.
    Open,
    /// Close it, and call [`Device::close_session`].
    Close(CloseReason),
}

impl Disposition {
    /// Returns `true` if the connection should stay open.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Disposition::Open)
    }
}

/// Why the runtime wants a connection closed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CloseReason {
    /// The peer missed [`KeepAliveConfig::missed_intervals`](crate::KeepAliveConfig)
    /// heartbeats in a row.
    PeerTimeout,
    /// The byte stream is no longer at a PDU boundary and there is no resynchronisation
    /// rule to recover with — AES70-3 §6.2.1.1 requires closing on a bad `SyncVal`, and a
    /// `PduSize` larger than the session buffer can never complete.
    Framing(CodecError),
}

/// A hook fired once per dispatched command and once per outbound PDU, for logging,
/// instrumentation and behavioural traces.
///
/// The runtime already knows the target, the method and the resulting [`Outcome`]; nothing
/// outside it does, because a `Device` is fed opaque byte fragments and answers in opaque
/// PDUs. Without this hook a transport can count connections and bytes but cannot say
/// *which* command a controller sent, which is exactly what a "why did that fail?" session
/// needs — so `oca-factory`'s `--verbose` is built on it.
///
/// Purely observational: the return value is `()`, it runs after the outcome is decided,
/// and an implementation that panics takes the device down. Keep it to formatting.
pub trait CommandObserver {
    /// A command that finished during dispatch, with its response outcome.
    fn dispatched(&self, session: SessionId, command: &Ocp1Command<'_>, outcome: Outcome);

    /// A command that a backing accepted for later completion. Its eventual response,
    /// if any, is seen by [`Self::transmitted`].
    fn deferred(&self, _session: SessionId, _command: &Ocp1Command<'_>) {}

    /// One whole PDU, exactly as it goes to the [`Transmit`], before the transport sees it.
    ///
    /// [`Outcome`] carries a status and a parameter count, not bytes, so `dispatched`
    /// alone cannot answer "what did the device actually say?" — which is the question a
    /// golden trace exists to pin down (ADR-0008). This hook answers it, at the PDU
    /// boundary the framer already provides rather than at a TCP segment boundary, which
    /// is arbitrary.
    ///
    /// Fires for every PDU the runtime emits on any path: responses, notifications fanned
    /// out to *other* sessions, and keep-alives. `session` names the session the PDU is
    /// destined for, which for a notification is not the session that provoked it.
    ///
    /// Ignoring PDUs is the default, because most observers only want commands.
    fn transmitted(&self, session: SessionId, pdu: &[u8]) {
        let _unused = (session, pdu);
    }
}

/// The [`Transmit`] the runtime actually writes through when an observer is installed.
///
/// A tee rather than a call at each `out.transmit` site: there are four of those and a
/// fifth inside [`Fanout`], and a trace that missed one would be silently incomplete.
/// Wrapping the transport once per entry point makes "every outbound PDU" a property of
/// the type rather than of five call sites staying in step.
struct Observed<'t> {
    inner: &'t mut dyn Transmit,
    observer: Option<&'t dyn CommandObserver>,
}

impl<'t> Observed<'t> {
    const fn new(observer: Option<&'t dyn CommandObserver>, inner: &'t mut dyn Transmit) -> Self {
        Observed { inner, observer }
    }
}

impl Transmit for Observed<'_> {
    fn transmit(&mut self, session: SessionId, pdu: &[u8]) {
        if let Some(observer) = self.observer {
            observer.transmitted(session, pdu);
        }
        self.inner.transmit(session, pdu);
    }
}

/// What [`Device::close_session`] released.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Closed {
    /// Object locks dropped.
    pub locks: usize,
    /// Subscriptions dropped.
    pub subscriptions: usize,
}

/// The AES70 device: an object tree, a subscription registry, and the pump between them
/// and a byte stream.
///
/// # Transport-agnostic on purpose
///
/// Bytes in through [`Device::feed`], PDUs out through [`Transmit`], time in through
/// [`Millis`]. Nothing here names a socket, a thread or a clock — ADR-0001 puts that
/// inversion at this line so the same runtime serves a desktop TCP listener and a
/// bare-metal link layer.
///
/// # What one `feed` does
///
/// 1. Marks the peer alive (any byte counts, as AES70.js does).
/// 2. Pushes into the session's [`FrameReader`](oca_codec::FrameReader) and drains every
///    whole PDU it completes — arbitrarily fragmented input is the normal case, not an
///    edge case, and the conformance suite re-runs every test through a proxy that splits
///    writes at random byte boundaries.
/// 3. For a keep-alive PDU: adopts the peer's interval and answers immediately.
/// 4. For a command PDU: dispatches **every** message in it. AES70 Explorer batches
///    `AddSubscription2` and `GetActionObjects` into one PDU on the very first exchange,
///    and one capture held 21 commands in a single PDU. Each `Ocp1CmdRrq` gets a response
///    echoing its handle, either during dispatch or on later completion. A plain
///    `Ocp1Cmd` gets no response.
/// 5. Fans out whatever events the dispatch raised, to whichever sessions subscribed.
/// 6. Emits the device's own heartbeat if one is due, and reports a dead peer.
pub struct Device<'a> {
    tree: ObjectTree<'a>,
    registry: &'a dyn SubscriptionTable,
    parameters: &'a mut [u8],
    events: &'a mut [u8],
    outbound: &'a mut [u8],
    next_session: u32,
    observer: Option<&'a dyn CommandObserver>,
}

impl<'a> Device<'a> {
    /// Validates a set of objects, binds them into a tree, and wires up the runtime.
    ///
    /// `nodes` is scratch of the same length as `objects`; fill it with
    /// [`Node::UNSET`](oca_core::Node::UNSET). This constructor uses the inline pending
    /// command table and performs no heap allocation.
    ///
    /// # Errors
    ///
    /// [`DeviceError::Tree`] for any structural violation
    /// ([`ObjectTree::build`](oca_core::ObjectTree::build) lists them: duplicate roles,
    /// application objects inside the reserved range, a non-empty root-block role, a
    /// manager with a container, a containment cycle …), [`DeviceError::MissingObject`] or
    /// [`DeviceError::WrongClass`] if the conformance floor is not met, and
    /// [`DeviceError::BufferTooSmall`] for an unusable scratch region.
    pub fn build(
        nodes: &'a mut [Node],
        objects: &'a mut [&'a mut dyn OcaObject],
        registry: &'a dyn SubscriptionTable,
        buffers: DeviceBuffers<'a>,
    ) -> Result<Device<'a>, DeviceError> {
        let tree = ObjectTree::build(nodes, objects)?;
        Device::from_tree(tree, registry, buffers)
    }

    /// Wires up the runtime around an already-built tree.
    ///
    /// With `alloc`, use `ObjectTree::build_with_pending_capacity` to configure the
    /// tree's deferred command capacity before passing it here.
    ///
    /// # Errors
    ///
    /// As [`Device::build`], minus the tree errors.
    pub fn from_tree(
        tree: ObjectTree<'a>,
        registry: &'a dyn SubscriptionTable,
        buffers: DeviceBuffers<'a>,
    ) -> Result<Device<'a>, DeviceError> {
        buffers.validate()?;
        let topology = tree.topology();
        require(&topology, ONO_DEVICE_MANAGER, &OCA_DEVICE_MANAGER)?;
        require(
            &topology,
            ONO_SUBSCRIPTION_MANAGER,
            &OCA_SUBSCRIPTION_MANAGER,
        )?;
        require(&topology, ONO_ROOT_BLOCK, &OCA_BLOCK)?;
        Ok(Device {
            tree,
            registry,
            parameters: buffers.parameters,
            events: buffers.events,
            outbound: buffers.outbound,
            next_session: 0,
            observer: None,
        })
    }

    /// Installs a [`CommandObserver`], replacing any previous one.
    ///
    /// Off by default: a device with no observer does one `Option` test per command.
    pub const fn observe(&mut self, observer: &'a dyn CommandObserver) {
        self.observer = Some(observer);
    }

    /// The object tree.
    #[must_use]
    pub const fn tree(&self) -> &ObjectTree<'a> {
        &self.tree
    }

    /// The object tree, mutably — for a device that changes its own state.
    pub const fn tree_mut(&mut self) -> &mut ObjectTree<'a> {
        &mut self.tree
    }

    /// The subscription registry.
    #[must_use]
    pub const fn registry(&self) -> &'a dyn SubscriptionTable {
        self.registry
    }

    /// Mints a fresh session identity for a newly accepted connection.
    ///
    /// Never returns [`SessionId::LOCAL`], which is reserved for device-internal calls and
    /// must never be handed to a peer — a remote holding it could strand locks the
    /// dispatcher refuses to record.
    pub const fn open_session(&mut self) -> SessionId {
        self.next_session = self.next_session.wrapping_add(1);
        if self.next_session == 0 {
            self.next_session = 1;
        }
        SessionId::new(self.next_session)
    }

    /// Tears a control session down and invalidates its outstanding completion tickets.
    ///
    /// Lock and subscription cleanup are mandatory. AES70-1 §26 rule 9 and AES70-3 §6.4.2 require a
    /// device to drop every lock *and* every subscription a failed connection held: a
    /// controller that dies holding a total lock would otherwise brick that object until
    /// reboot, and a stale subscription would aim notifications at a session identity that
    /// a later connection may be given. Idempotent.
    pub fn close_session(&mut self, session: SessionId) -> Closed {
        Closed {
            locks: self.tree.release_session(session),
            subscriptions: self.registry.release_session(session),
        }
    }

    /// Feeds received bytes in, and puts whatever they provoke on the wire.
    ///
    /// `bytes` may be any fragment of the stream — a single byte, several whole PDUs, or
    /// half of one. All of it is consumed unless the connection must close.
    ///
    /// # This does not heartbeat
    ///
    /// `feed` sends only what the input provokes: a reply to a keep-alive, a response to
    /// each `Ocp1CmdRrq`, a notification to each subscriber. The device's *own* heartbeat
    /// and its dead-peer check live in [`Device::poll`], which the transport must call on
    /// a timer. The split is deliberate: it makes the output a pure function of the bytes
    /// received, so feeding a stream whole and feeding it one byte at a time produce
    /// byte-identical results — which is exactly what the conformance suite's
    /// fragmentation proxy tests, and what `tests/controller_sequence.rs` asserts.
    pub fn feed(
        &mut self,
        session: &mut Session<'_>,
        bytes: &[u8],
        now: Millis,
        out: &mut dyn Transmit,
    ) -> Disposition {
        {
            let (_, _, keepalive, _) = session.parts();
            keepalive.note_rx(now);
        }

        let mut observed = Observed::new(self.observer, out);
        let out = &mut observed;
        let mut rest = bytes;
        while !rest.is_empty() {
            let taken = {
                let (_, framer, _, _) = session.parts();
                framer.push(rest)
            };
            rest = rest.get(taken..).unwrap_or(&[]);
            if let close @ Disposition::Close(_) = self.drain(session, now, &mut *out) {
                return close;
            }
            if taken == 0 {
                // The buffer is full and draining freed nothing, which can only mean the
                // PDU at the front is larger than the session buffer — `drain` reports
                // that as a terminal framing error, so reaching here at all is a
                // belt-and-braces guard rather than an expected path.
                return Disposition::Close(CloseReason::Framing(CodecError::BufferFull {
                    needed: rest.len(),
                    available: 0,
                }));
            }
        }
        Disposition::Open
    }

    /// Advances the heartbeat: emits one if due, and reports a peer that has gone silent.
    ///
    /// Call this whenever the transport has nothing to feed — at least once per heartbeat
    /// period, which for the AES70 Explorer default is every 750 ms.
    pub fn poll(
        &mut self,
        session: &mut Session<'_>,
        now: Millis,
        out: &mut dyn Transmit,
    ) -> Disposition {
        let mut observed = Observed::new(self.observer, out);
        let (id, _, keepalive, stats) = session.parts();
        if keepalive.peer_is_dead(now) {
            return Disposition::Close(CloseReason::PeerTimeout);
        }
        if keepalive.heartbeat_due(now) {
            self.send_keepalive(id, keepalive, stats, now, &mut observed);
        }
        Disposition::Open
    }

    /// Consumes a pending ticket and sends its response on the original session.
    ///
    /// Successful Sets also notify subscribers using the effective value from the
    /// backing. A command that did not request a response can still send notifications.
    ///
    /// # Errors
    ///
    /// [`CompletionError`] if the ticket is no longer pending, including after
    /// [`Self::close_session`]. No response or notification is emitted in that case.
    pub fn complete(
        &mut self,
        ticket: CompletionTicket,
        result: Completion<'_>,
        out: &mut dyn Transmit,
    ) -> Result<(), CompletionError> {
        let mut observed = Observed::new(self.observer, out);
        let mut writer = SliceWriter::new(self.parameters);
        let mut sink = Fanout::new(self.registry, self.outbound, &mut observed);
        let completed = self
            .tree
            .complete(ticket, result, &mut sink, self.events, &mut writer)?;
        if let Some(handle) = completed.handle {
            send_response(
                completed.session,
                handle,
                completed.outcome,
                writer.written(),
                self.outbound,
                &mut observed,
            );
        }
        Ok(())
    }

    /// Raises an event with an already-marshalled payload, from outside any command.
    ///
    /// For a device whose state changes on its own — a sensor reading, a front-panel knob.
    /// `data` must be exactly what the event's payload looks like on the wire; for
    /// `PropertyChanged` that is
    /// [`encode_property_changed`](oca_core::encode_property_changed)'s output, and
    /// [`Device::notify_property_changed`] does the marshalling for you.
    pub fn notify(
        &mut self,
        emitter: ONo,
        event: EventId,
        data: &[u8],
        out: &mut dyn Transmit,
    ) -> FanoutCounts {
        use oca_core::EventSink;
        let mut observed = Observed::new(self.observer, out);
        let mut sink = Fanout::new(self.registry, &mut *self.outbound, &mut observed);
        sink.emit(emitter, event, data);
        sink.into_counts()
    }

    /// Injects a bare OCP.1 value for a change made outside OCA.
    ///
    /// A changed value emits PropertyChanged with CurrentChanged through the same
    /// subscriptions as a controller Set. A duplicate emits nothing. Controller
    /// locks do not gate injection. For a backed property, update the backing before
    /// calling so its synchronous read returns the supplied bytes.
    ///
    /// # Errors
    ///
    /// As [`ObjectTree::inject_property_changed`]. The event buffer must fit the
    /// property ID, encoded value and change type.
    pub fn inject_property_changed(
        &mut self,
        ono: ONo,
        property: PropertyId,
        value: &[u8],
        out: &mut dyn Transmit,
    ) -> Result<FanoutCounts, OcaStatus> {
        let mut observed = Observed::new(self.observer, out);
        let mut sink = Fanout::new(self.registry, self.outbound, &mut observed);
        self.tree
            .inject_property_changed(ono, property, value, &mut sink, self.events)?;
        Ok(sink.into_counts())
    }

    /// Reads a property's current value from its backing or object and notifies every
    /// subscriber.
    ///
    /// The device-initiated counterpart of what a generated setter does during dispatch.
    /// Locks are deliberately not consulted: this is device-internal state access on the
    /// notification path, which has no session of its own.
    ///
    /// # Errors
    ///
    /// [`OcaStatus::BadONo`] for an unknown object, [`OcaStatus::ParameterError`] for a
    /// property the class does not declare, [`OcaStatus::NotImplemented`] for one it
    /// declares but cannot produce, a backing error, or [`OcaStatus::BufferOverflow`] if
    /// the payload does not fit the events buffer.
    pub fn notify_property_changed(
        &mut self,
        emitter: ONo,
        property: PropertyId,
        change: PropertyChangeType,
        out: &mut dyn Transmit,
    ) -> Result<FanoutCounts, OcaStatus> {
        let mut observed = Observed::new(self.observer, out);
        let mut sink = Fanout::new(self.registry, self.outbound, &mut observed);
        self.tree
            .notify_property_changed(emitter, property, change, &mut sink, self.events)?;
        Ok(sink.into_counts())
    }

    /// Drains every whole PDU the session's buffer now holds.
    fn drain(
        &mut self,
        session: &mut Session<'_>,
        now: Millis,
        out: &mut dyn Transmit,
    ) -> Disposition {
        loop {
            let (id, framer, keepalive, stats) = session.parts();
            match framer.next_pdu() {
                Ok(None) => return Disposition::Open,
                Err(error) => {
                    // A PDU too large for the buffer is the failure ADR-0007's margin gate
                    // exists to catch, so its declared size is recorded before the
                    // connection goes away with it. Nothing else here knows a `PduSize`.
                    if let CodecError::PduTooLarge { declared, .. } = error {
                        stats.note_pdu_size(declared);
                    }
                    if is_terminal(&error) {
                        return Disposition::Close(CloseReason::Framing(error));
                    }
                    // The frame was well-formed enough to delimit, so the stream is still
                    // at a PDU boundary: skip this one and keep going. Being lenient here
                    // is what keeps a fuzzer's corrupt payload from dropping a connection
                    // that is otherwise perfectly synchronised.
                    stats.malformed = stats.malformed.saturating_add(1);
                    continue;
                }
                Ok(pdu) => {
                    let Some(pdu) = pdu else {
                        return Disposition::Open;
                    };
                    stats.pdus = stats.pdus.saturating_add(1);
                    stats.note_pdu_size(pdu.header().pdu_size);
                    match pdu.message_type() {
                        MessageType::KeepAlive => {
                            for message in pdu.messages() {
                                if let Ok(Message::KeepAlive(peer)) = message {
                                    stats.keepalives_rx = stats.keepalives_rx.saturating_add(1);
                                    keepalive.note_peer(peer.as_millis(), now);
                                }
                            }
                            // Answer before anything else happens on this connection: the
                            // Explorer sends no commands at all until it sees this.
                            self.send_keepalive(id, keepalive, stats, now, out);
                        }
                        MessageType::Command | MessageType::CommandRrq => {
                            for message in pdu.messages() {
                                if let Ok(Message::Command(command)) = message {
                                    stats.commands = stats.commands.saturating_add(1);
                                    self.execute(id, &command, stats, out);
                                }
                            }
                        }
                        MessageType::Response
                        | MessageType::Notification1
                        | MessageType::Notification2 => {
                            // A controller has no business sending these to a device.
                            // Ignore rather than close: an unexpected PDU is not a framing
                            // failure, and the stream is still synchronised.
                            stats.ignored = stats.ignored.saturating_add(1);
                        }
                    }
                }
            }
        }
    }

    /// Dispatches one command and, if it was an `Ocp1CmdRrq`, answers it.
    fn execute(
        &mut self,
        session: SessionId,
        command: &Ocp1Command<'_>,
        stats: &mut SessionStats,
        out: &mut dyn Transmit,
    ) {
        let observer = self.observer;
        let Device {
            tree,
            registry,
            parameters,
            events,
            outbound,
            ..
        } = self;

        let mut writer = SliceWriter::new(parameters);
        let dispatch = {
            let mut sink = Fanout::new(*registry, outbound, &mut *out);
            tree.dispatch(session, command, &mut sink, events, &mut writer)
        };

        let Dispatch::Completed(outcome) = dispatch else {
            if let Some(observer) = observer {
                observer.deferred(session, command);
            }
            return;
        };
        if let Some(observer) = observer {
            observer.dispatched(session, command, outcome);
        }

        if command.response_required
            && send_response(
                session,
                command.handle,
                outcome,
                writer.written(),
                outbound,
                out,
            )
        {
            stats.responses = stats.responses.saturating_add(1);
        }
    }

    fn send_keepalive(
        &mut self,
        session: SessionId,
        keepalive: &mut KeepAlive,
        stats: &mut SessionStats,
        now: Millis,
        out: &mut dyn Transmit,
    ) {
        let message = keepalive.message();
        if let Ok(pdu) = PduRef::single(&message).encode_to_slice(&mut *self.outbound) {
            out.transmit(session, pdu);
            keepalive.note_tx(now);
            stats.keepalives_tx = stats.keepalives_tx.saturating_add(1);
        }
    }
}

/// Marshals an immediate or deferred response, falling back to a status-only response
/// if the outbound buffer cannot hold the payload.
fn send_response(
    session: SessionId,
    handle: Handle,
    outcome: Outcome,
    payload: &[u8],
    outbound: &mut [u8],
    out: &mut dyn Transmit,
) -> bool {
    let fields = if !outcome.is_ok() || outcome.param_count == 0 {
        Ok(Ocp1Parameters::EMPTY)
    } else {
        Ocp1Parameters::new(outcome.param_count, payload)
    };
    let response = match fields {
        Ok(fields) => Ocp1Response::new(handle, outcome.status, fields),
        Err(_) => Ocp1Response::status_only(handle, OcaStatus::DeviceError),
    };

    if let Ok(pdu) = PduRef::single(&response).encode_to_slice(&mut *outbound) {
        out.transmit(session, pdu);
        return true;
    }
    let fallback = Ocp1Response::status_only(handle, OcaStatus::BufferOverflow);
    if let Ok(pdu) = PduRef::single(&fallback).encode_to_slice(outbound) {
        out.transmit(session, pdu);
        true
    } else {
        false
    }
}

impl fmt::Debug for Device<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Device")
            .field("objects", &self.tree.len())
            .field("subscriptions", &self.registry.subscription_count())
            .finish_non_exhaustive()
    }
}

/// A framing error the stream cannot be resynchronised after.
///
/// AES70-3 §6.2.1.1 requires closing the connection on a bad `SyncVal`, and there is no
/// resynchronisation rule to recover with. A `PduSize` below the header, or larger than
/// the session buffer, can likewise never complete — the reader would stall forever
/// waiting for bytes that will not fit.
fn is_terminal(error: &CodecError) -> bool {
    matches!(
        error,
        CodecError::BadSync(_) | CodecError::PduTooShort(_) | CodecError::PduTooLarge { .. }
    )
}

/// Requires a reserved object number to be occupied by the class AES70 puts there.
fn require(topology: &Topology<'_>, ono: ONo, class: &'static ClassDef) -> Result<(), DeviceError> {
    match topology.get(ono) {
        None => Err(DeviceError::MissingObject {
            ono,
            class: class.name,
        }),
        Some(node) if !node.class().is_a(&class.class_id) => Err(DeviceError::WrongClass {
            ono,
            expected: class.name,
            found: node.class().name,
        }),
        Some(_) => Ok(()),
    }
}
