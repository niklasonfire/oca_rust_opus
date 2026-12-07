//! The [`OcaObject`] dispatch trait and the [`CallContext`] a method body works against.

use core::fmt;

use oca_codec::{CodecError, Decode, Encode, Reader, SliceWriter, Writer};
use oca_types::{EventId, MethodId, ONo, OcaStatus, PropertyId};

use crate::backing::{
    emit_backed_change, BackingResult, CommandDeferral, DeferredResponse, PendingProperty,
    PropertyBacking,
};
use crate::class::ClassDef;
use crate::event::{
    encode_property_changed, EventSink, PropertyChangeType, EVENT_PROPERTY_CHANGED,
};
use crate::injection::BackingValueCache;
use crate::lock::{LockState, SessionId};
use crate::root::OcaRoot;
use crate::tree::Topology;

type ValueValidator<'a> = dyn Fn(&[u8]) -> Result<(), MethodError> + 'a;

pub(crate) type PropertyReader<'a> =
    dyn Fn(ONo, PropertyId, &mut dyn Writer) -> Result<bool, MethodError> + 'a;

/// A method invocation that did not succeed, carrying the `OcaStatus` to report.
///
/// Exists so generated method bodies can use `?` on codec calls: the
/// [`From<CodecError>`](MethodError::from) impl below is the one place where a
/// marshalling failure becomes an AES70 status, so all 119 classes get the same answer
/// without restating it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct MethodError(OcaStatus);

impl MethodError {
    /// The method is declared by the class but has no implementation (`OcaStatus` 8).
    ///
    /// AES70-2 §B.3.0 requires every non-mandatory method to answer exactly this rather
    /// than to be absent, and AES70.js swallows it silently — so it is the correct stub.
    pub const NOT_IMPLEMENTED: MethodError = MethodError(OcaStatus::NotImplemented);
    /// Another session holds a lock that forbids this access (`OcaStatus` 3).
    pub const LOCKED: MethodError = MethodError(OcaStatus::Locked);
    /// The parameter block does not match the method signature (`OcaStatus` 6).
    pub const PARAMETER_ERROR: MethodError = MethodError(OcaStatus::ParameterError);
    /// A parameter's bytes were not well-formed (`OcaStatus` 4).
    pub const BAD_FORMAT: MethodError = MethodError(OcaStatus::BadFormat);
    /// A parameter's value was outside its permitted range (`OcaStatus` 7).
    pub const OUT_OF_RANGE: MethodError = MethodError(OcaStatus::ParameterOutOfRange);
    /// The request makes no sense in the object's current state (`OcaStatus` 9).
    pub const INVALID_REQUEST: MethodError = MethodError(OcaStatus::InvalidRequest);
    /// Something went wrong inside the device (`OcaStatus` 2).
    pub const DEVICE_ERROR: MethodError = MethodError(OcaStatus::DeviceError);

    /// Wraps a status.
    ///
    /// [`OcaStatus::Ok`] is not a failure; passing it yields
    /// [`MethodError::DEVICE_ERROR`], because reporting success through the error channel
    /// would silently drop the response parameters.
    #[must_use]
    pub const fn new(status: OcaStatus) -> MethodError {
        if status.is_ok() {
            MethodError::DEVICE_ERROR
        } else {
            MethodError(status)
        }
    }

    /// The status to put in the `Ocp1Response`. Never [`OcaStatus::Ok`].
    #[must_use]
    pub const fn status(self) -> OcaStatus {
        self.0
    }
}

impl From<OcaStatus> for MethodError {
    fn from(status: OcaStatus) -> Self {
        MethodError::new(status)
    }
}

/// Maps a marshalling failure onto the AES70 status a controller should see.
///
/// The mapping is total and lives here rather than in `oca-codec`, which has no business
/// knowing about device semantics:
///
/// | `CodecError` | `OcaStatus` | why |
/// |---|---|---|
/// | `Truncated`, `TrailingBytes`, `ParameterCountMismatch`, `SizeMismatch`, `FixedLengthMismatch` | `ParameterError` (6) | the parameter block does not fit the signature |
/// | `InvalidUtf8`, `InvalidEnumValue` | `BadFormat` (4) | the bytes are present but not well-formed |
/// | `BufferFull`, `LengthOverflow` | `BufferOverflow` (14) | the *response* did not fit |
/// | anything else | `DeviceError` (2) | PDU-level errors cannot occur inside a parameter block |
impl From<CodecError> for MethodError {
    fn from(error: CodecError) -> Self {
        MethodError(match error {
            CodecError::Truncated { .. }
            | CodecError::TrailingBytes(_)
            | CodecError::ParameterCountMismatch { .. }
            | CodecError::SizeMismatch { .. }
            | CodecError::FixedLengthMismatch { .. } => OcaStatus::ParameterError,
            CodecError::InvalidUtf8 | CodecError::InvalidEnumValue { .. } => OcaStatus::BadFormat,
            CodecError::BufferFull { .. } | CodecError::LengthOverflow { .. } => {
                OcaStatus::BufferOverflow
            }
            _ => OcaStatus::DeviceError,
        })
    }
}

impl fmt::Debug for MethodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MethodError({:?})", self.0)
    }
}

impl fmt::Display for MethodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl core::error::Error for MethodError {}

/// What one link of the dispatch chain did with a method.
///
/// A class handles the definition levels it and its ancestors own; anything else is
/// [`Invoked::Unhandled`], and the *dispatcher* — not the class — decides whether that
/// means `NotImplemented` or `BadMethod` by consulting [`ClassDef::declares_method`].
/// Generated code therefore only needs match arms for methods it actually implements.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Invoked {
    /// The method ran. `params` output parameters were written to the sink.
    Completed {
        /// Status for the `Ocp1Response`. Usually [`OcaStatus::Ok`]; the batch methods use
        /// [`OcaStatus::PartiallySucceeded`] while still returning parameters.
        status: OcaStatus,
        /// How many output parameters were written. Becomes `Ocp1Parameters::count`.
        params: u8,
    },
    /// No implementation at any level of this object's lineage.
    Unhandled,
}

impl Invoked {
    /// Success with no output parameters.
    pub const NONE: Invoked = Invoked::Completed {
        status: OcaStatus::Ok,
        params: 0,
    };

    /// Success with `params` output parameters written.
    #[must_use]
    pub const fn ok(params: u8) -> Invoked {
        Invoked::Completed {
            status: OcaStatus::Ok,
            params,
        }
    }

    /// Completion with an explicit status, for methods such as `AddSubscription2List`
    /// that return parameters alongside [`OcaStatus::PartiallySucceeded`].
    #[must_use]
    pub const fn with_status(status: OcaStatus, params: u8) -> Invoked {
        Invoked::Completed { status, params }
    }
}

/// The result of one link of the dispatch chain.
pub type MethodResult = Result<Invoked, MethodError>;

/// Whether a property read found the property.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PropertyRead {
    /// The value was written to the sink.
    Encoded,
    /// No level of this object's lineage can produce this property's value.
    Unhandled,
}

/// The result of a generic property read.
pub type PropertyResult = Result<PropertyRead, MethodError>;

/// Everything a method body may reach outside its own object.
///
/// Built by [`ObjectTree::dispatch`](crate::ObjectTree::dispatch) for the duration of one
/// command and dropped afterwards. It carries:
///
/// * the [`SessionId`] the command arrived on — the whole reason locking works;
/// * a [`Topology`] view of the object tree, so a block can answer `GetActionObjects`
///   without needing mutable access to its members (which the borrow checker would refuse
///   while the block itself is borrowed);
/// * an [`EventSink`] plus a scratch buffer, so raising `PropertyChanged` needs no
///   allocator and no knowledge of subscriptions;
/// * an optional [`PropertyBacking`] for the target object and access to the pending
///   command table during tree dispatch;
/// * read access to selected properties of other objects, for queries like role-path
///   search that include live labels.
pub struct CallContext<'a> {
    session: SessionId,
    topology: Topology<'a>,
    events: &'a mut dyn EventSink,
    scratch: &'a mut [u8],
    backing: Option<&'a mut dyn PropertyBacking>,
    backed_values: Option<&'a mut BackingValueCache>,
    deferral: Option<CommandDeferral<'a>>,
    parameter_count: u8,
    other_properties: Option<&'a PropertyReader<'a>>,
}

/// A scratch buffer big enough for any `PropertyChanged` payload a scalar or short-string
/// property produces, with generous headroom.
///
/// Collection properties can exceed it; size the buffer for the largest property the
/// device actually exposes. [`CallContext::property_changed`] reports
/// [`OcaStatus::BufferOverflow`] rather than truncating.
pub const RECOMMENDED_EVENT_SCRATCH: usize = 1024;

impl<'a> CallContext<'a> {
    /// Assembles a context. Normally called by
    /// [`ObjectTree::dispatch`](crate::ObjectTree::dispatch), not by hand.
    #[must_use]
    pub fn new(
        session: SessionId,
        topology: Topology<'a>,
        events: &'a mut dyn EventSink,
        scratch: &'a mut [u8],
    ) -> CallContext<'a> {
        CallContext {
            session,
            topology,
            events,
            scratch,
            backing: None,
            backed_values: None,
            deferral: None,
            parameter_count: 0,
            other_properties: None,
        }
    }

    pub(crate) fn with_property_reader(mut self, reader: &'a PropertyReader<'a>) -> Self {
        self.other_properties = Some(reader);
        self
    }

    /// The number of input parameters declared in the command.
    #[must_use]
    pub const fn parameter_count(&self) -> u8 {
        self.parameter_count
    }

    /// Marshals a property of another object, using its backing if selected.
    /// Returns false without writing if another session's lock prohibits reading.
    ///
    /// # Errors
    ///
    /// An unknown target or property, or a read or marshalling error.
    pub fn read_other_property(
        &self,
        target: ONo,
        property: PropertyId,
        out: &mut dyn Writer,
    ) -> Result<bool, MethodError> {
        self.other_properties.ok_or(MethodError::NOT_IMPLEMENTED)?(target, property, out)
    }

    pub(crate) fn with_backing(
        mut self,
        backing: Option<&'a mut dyn PropertyBacking>,
        values: Option<&'a mut BackingValueCache>,
        param_count: u8,
        deferral: CommandDeferral<'a>,
    ) -> Self {
        self.backing = backing;
        self.backed_values = values;
        self.deferral = Some(deferral);
        self.parameter_count = param_count;
        self
    }

    pub(crate) fn is_deferred(&self) -> bool {
        self.deferral
            .as_ref()
            .is_some_and(|deferral| deferral.accepted)
    }

    /// Returns whether any session has a deferred Set for this object and property.
    #[must_use]
    pub fn has_pending_set(&self, ono: ONo, property: PropertyId) -> bool {
        self.deferral
            .as_ref()
            .is_some_and(|deferral| deferral.has_pending_set(ono, property))
    }

    /// Answers a generated getter using its local value or the selected backing.
    ///
    /// # Errors
    ///
    /// A backing or marshalling error, or Busy when a deferred command has no slot.
    pub fn get_property_response(
        &mut self,
        ono: ONo,
        property: PropertyId,
        local: &impl Encode,
        out: &mut dyn Writer,
    ) -> MethodResult {
        self.get_property(ono, property, local, None::<[&u8; 2]>, out, None)
    }

    /// As [`Self::get_property_response`], with minimum and maximum return parameters.
    /// The bounds are captured at dispatch for a deferred Get.
    ///
    /// # Errors
    ///
    /// As [`Self::get_property_response`]. Deferred bounds must fit in eight bytes.
    pub fn get_ranged_property_response(
        &mut self,
        ono: ONo,
        property: PropertyId,
        local: &impl Encode,
        bounds: [&impl Encode; 2],
        out: &mut dyn Writer,
    ) -> MethodResult {
        self.get_property(ono, property, local, Some(bounds), out, None)
    }

    /// Answers a getter after validating its synchronous backing's encoded value.
    /// Deferred values are checked by [`OcaObject::validate_backed_value`] at completion.
    ///
    /// # Errors
    ///
    /// As [`Self::get_property_response`], or if the backing's bytes fail validation.
    pub fn get_checked_property_response(
        &mut self,
        ono: ONo,
        property: PropertyId,
        local: &impl Encode,
        bounds: Option<[&impl Encode; 2]>,
        out: &mut dyn Writer,
        validate: &ValueValidator<'_>,
    ) -> MethodResult {
        self.get_property(ono, property, local, bounds, out, Some(validate))
    }

    fn get_property(
        &mut self,
        ono: ONo,
        property: PropertyId,
        local: &impl Encode,
        bounds: Option<[&impl Encode; 2]>,
        out: &mut dyn Writer,
        validate: Option<&ValueValidator<'_>>,
    ) -> MethodResult {
        if let Some(backing) = self
            .backing
            .as_deref_mut()
            .filter(|b| b.backs(ono, property))
        {
            let result = if let Some(validate) = validate {
                let mut value = SliceWriter::new(self.scratch);
                let result = backing.read_command(ono, property, &mut value)?;
                if result == BackingResult::Ready {
                    validate(value.written())?;
                    out.write_bytes(value.written())?;
                }
                result
            } else {
                backing.read_command(ono, property, out)?
            };
            if result == BackingResult::Pending {
                self.deferral
                    .as_mut()
                    .ok_or(MethodError::NOT_IMPLEMENTED)?
                    .start(
                        backing,
                        ono,
                        property,
                        PendingProperty::Get,
                        DeferredResponse::get(bounds)?,
                    )?;
                return Ok(Invoked::NONE);
            }
        } else if let Some(validate) = validate {
            let mut value = SliceWriter::new(self.scratch);
            local.encode(&mut value)?;
            validate(value.written())?;
            out.write_bytes(value.written())?;
        } else {
            local.encode(out)?;
        }
        if let Some([min, max]) = bounds {
            min.encode(out)?;
            max.encode(out)?;
            Ok(Invoked::ok(3))
        } else {
            Ok(Invoked::ok(1))
        }
    }

    /// Validates a generated setter's parameter as wire type `T` and offers its
    /// original OCP.1 bytes to the backing. If the property uses local storage,
    /// returns `false` and leaves the parameter reader untouched. Returns `true`
    /// for a backing that completed the operation or accepted a ticket.
    ///
    /// On successful completion, the stack reads back the effective value and
    /// emits `PropertyChanged` (`CurrentChanged`). If readback or event marshalling
    /// fails, the response still reports the backing's successful write.
    ///
    /// # Errors
    ///
    /// The backing's write error or a malformed parameter block.
    pub fn set_backed_property<'wire, T: Decode<'wire>>(
        &mut self,
        ono: ONo,
        property: PropertyId,
        params: &mut Reader<'wire>,
    ) -> Result<bool, MethodError> {
        self.set_backed_property_with::<T>(ono, property, params, |_, _, _| Ok(OcaStatus::Ok))
    }

    /// Like [`Self::set_backed_property`], reconciling dependent object state from the
    /// effective backing value before publishing a synchronous write.
    ///
    /// # Errors
    ///
    /// As [`Self::set_backed_property`], or an error from reconciliation. The deferred
    /// path uses [`OcaObject::reconcile_backed_property`] at completion.
    pub fn set_backed_property_with<'wire, T: Decode<'wire>>(
        &mut self,
        ono: ONo,
        property: PropertyId,
        params: &mut Reader<'wire>,
        reconcile: impl FnOnce(
            Option<&[u8]>,
            &dyn PropertyBacking,
            &mut dyn EventSink,
        ) -> Result<OcaStatus, MethodError>,
    ) -> Result<bool, MethodError> {
        self.set_backed_property_impl::<T>(ono, property, params, |prefix, _, backing, events| {
            reconcile(prefix, backing, events).map(|status| (status, true))
        })
    }

    /// Like [`Self::set_backed_property`], checking the effective bytes before publication.
    ///
    /// # Errors
    ///
    /// As [`Self::set_backed_property`]. An invalid readback suppresses publication.
    pub fn set_checked_backed_property<'wire, T: Decode<'wire>>(
        &mut self,
        ono: ONo,
        property: PropertyId,
        params: &mut Reader<'wire>,
        validate: &ValueValidator<'_>,
    ) -> Result<bool, MethodError> {
        self.set_backed_property_impl::<T>(ono, property, params, |_, value, _, _| {
            let publish = value.is_some_and(|bytes| validate(bytes).is_ok());
            Ok((OcaStatus::Ok, publish))
        })
    }

    fn set_backed_property_impl<'wire, T: Decode<'wire>>(
        &mut self,
        ono: ONo,
        property: PropertyId,
        params: &mut Reader<'wire>,
        reconcile: impl FnOnce(
            Option<&[u8]>,
            Option<&[u8]>,
            &dyn PropertyBacking,
            &mut dyn EventSink,
        ) -> Result<(OcaStatus, bool), MethodError>,
    ) -> Result<bool, MethodError> {
        let Some(backing) = self.backing.as_mut().filter(|b| b.backs(ono, property)) else {
            return Ok(false);
        };
        if self.parameter_count != 1 {
            return Err(MethodError::PARAMETER_ERROR);
        }
        let value = params.peek_rest();
        T::decode(params)?;
        params.expect_exhausted()?;
        match backing.write_command(ono, property, value)? {
            BackingResult::Ready => {
                emit_backed_change(
                    &**backing,
                    ono,
                    property,
                    self.events,
                    self.scratch,
                    self.backed_values.as_deref_mut(),
                    reconcile,
                )?;
            }
            BackingResult::Pending => self
                .deferral
                .as_mut()
                .ok_or(MethodError::NOT_IMPLEMENTED)?
                .start(
                    &mut **backing,
                    ono,
                    property,
                    PendingProperty::Set(value),
                    DeferredResponse::Set,
                )?,
        }
        Ok(true)
    }

    /// The backing registered for the target, if any. Select a property with
    /// [`PropertyBacking::backs`] before reading it.
    #[must_use]
    pub fn property_backing(&self) -> Option<&dyn PropertyBacking> {
        self.backing.as_deref()
    }

    /// The control session this command arrived on.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    /// An immutable view of the device's object tree.
    #[must_use]
    pub const fn topology(&self) -> Topology<'a> {
        self.topology
    }

    /// Raises an event with an already-marshalled payload.
    pub fn emit(&mut self, emitter: ONo, event: EventId, data: &[u8]) {
        self.events.emit(emitter, event, data);
    }

    /// Raises `PropertyChanged` (event `1.1`) for `property` on `emitter`.
    ///
    /// Marshals `PropertyID ‖ value ‖ ChangeType` into the context's scratch buffer and
    /// hands it to the sink. Every generated setter ends with a call to this, or to
    /// [`CallContext::property_current_changed`].
    ///
    /// # Errors
    ///
    /// [`MethodError`] carrying [`OcaStatus::BufferOverflow`] if the payload does not fit
    /// the scratch buffer; see [`RECOMMENDED_EVENT_SCRATCH`].
    pub fn property_changed<T: Encode + ?Sized>(
        &mut self,
        emitter: ONo,
        property: PropertyId,
        value: &T,
        change: PropertyChangeType,
    ) -> Result<(), MethodError> {
        let CallContext {
            events, scratch, ..
        } = self;
        let mut w = SliceWriter::new(scratch);
        encode_property_changed(property, value, change, &mut w)?;
        let written = w.len();
        events.emit(emitter, EVENT_PROPERTY_CHANGED, scratch.split_at(written).0);
        Ok(())
    }

    /// Shorthand for [`PropertyChangeType::CurrentChanged`], the setter case.
    ///
    /// # Errors
    ///
    /// As [`CallContext::property_changed`].
    pub fn property_current_changed<T: Encode + ?Sized>(
        &mut self,
        emitter: ONo,
        property: PropertyId,
        value: &T,
    ) -> Result<(), MethodError> {
        self.property_changed(emitter, property, value, PropertyChangeType::CurrentChanged)
    }
}

impl fmt::Debug for CallContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallContext")
            .field("session", &self.session)
            .field("objects", &self.topology.len())
            .field("scratch", &self.scratch.len())
            .finish_non_exhaustive()
    }
}

/// One addressable AES70 object.
///
/// # What a class must supply
///
/// Only four methods. [`OcaObject::root`] and [`OcaObject::root_mut`] expose the embedded
/// [`OcaRoot`], which carries every object's universal state — class identity, object
/// number, role, owner, lockability and the lock itself — so identity questions need no
/// per-class code at all. [`OcaObject::call`] and [`OcaObject::get_property`] are the two
/// generated match cascades. [`OcaObject::apply_property_value`] is an additional
/// cascade for classes that support external injection.
///
/// # The shape generated code takes
///
/// Classes compose rather than inherit: `OcaSwitch` embeds an `OcaActuator`, which embeds
/// an `OcaWorker`, which embeds an `OcaRoot`. Each level answers its own `DefLevel` and
/// forwards anything else to the level below, ending at
/// [`OcaRoot::call_root`](crate::OcaRoot::call_root):
///
/// ```ignore
/// impl OcaSwitch {
///     fn dispatch_chain(&mut self, cx: &mut CallContext<'_>, method: MethodId,
///                       params: &mut Reader<'_>, out: &mut dyn Writer) -> MethodResult {
///         if method.def_level == 4 {
///             return match method.index {
///                 1 => {
///                     cx.get_property_response(self.object_number(), PropertyId::new(4, 1),
///                                              &self.position, out)
///                 }
///                 2 => {
///                     let ono = self.object_number();
///                     let property = PropertyId::new(4, 1);
///                     if !cx.set_backed_property::<u16>(ono, property, params)? {
///                         self.position = u16::decode(params)?;
///                         cx.property_current_changed(ono, property, &self.position)?;
///                     }
///                     Ok(Invoked::NONE)
///                 }
///                 _ => Ok(Invoked::Unhandled),
///             };
///         }
///         self.base.dispatch_chain(cx, method, params, out)
///     }
/// }
/// ```
///
/// The `_ => Ok(Invoked::Unhandled)` arm covers both a method the class declares but does
/// not implement and one that does not exist; the dispatcher separates them from the
/// static [`ClassDef`]. Nothing here allocates, nothing is dynamically looked up, and the
/// whole cascade compiles to nested jump tables.
///
/// # Contract
///
/// * **Never panic.** Every input reaching `call` is attacker-controlled.
/// * On [`Invoked::Completed`] with [`OcaStatus::Ok`], exactly `params` output parameters
///   must have been written to `out`.
/// * On `Err`, nothing useful may have been written; the dispatcher discards the buffer.
pub trait OcaObject {
    /// The universal `OcaRoot` state embedded in this object.
    fn root(&self) -> &OcaRoot;

    /// Mutable access to the universal `OcaRoot` state.
    fn root_mut(&mut self) -> &mut OcaRoot;

    /// Invokes `method`, decoding from `params` and writing return values to `out`.
    ///
    /// Implementations must handle their own definition level and delegate every other
    /// level towards `OcaRoot`.
    ///
    /// # Errors
    ///
    /// A [`MethodError`] carrying the `OcaStatus` for the response.
    fn call(
        &mut self,
        cx: &mut CallContext<'_>,
        method: MethodId,
        params: &mut Reader<'_>,
        out: &mut dyn Writer,
    ) -> MethodResult;

    /// Writes a property's current value to `out` in wire form.
    ///
    /// This is the generic escape hatch the subscription machinery needs: to send a
    /// `PropertyChanged` for an arbitrary [`PropertyId`], the runtime must be able to read
    /// a property without knowing which class it belongs to or which getter serves it.
    /// This method reads object storage. [`ObjectTree::read_property`](crate::ObjectTree::read_property)
    /// consults the backing when one supplies the requested property.
    ///
    /// The value is written bare — exactly the bytes that go between the property id and
    /// the change type in an `OcaPropertyChangedEventData`.
    ///
    /// # Errors
    ///
    /// A [`MethodError`] if the value could not be marshalled.
    fn get_property(&self, id: PropertyId, out: &mut dyn Writer) -> PropertyResult;

    /// Validates one bare OCP.1 value for an injectable property.
    ///
    /// Given a local event writer, also stores the value if it changed, writes its
    /// canonical encoding to that writer, and returns whether the field changed.
    /// Without a writer, validates the wire type and bounds for a backed property
    /// and returns false. A failure leaves object state untouched.
    ///
    /// # Errors
    ///
    /// An unsupported property, invalid value, range violation or encoding failure.
    fn apply_property_value(
        &mut self,
        _id: PropertyId,
        _bytes: &[u8],
        _local: Option<&mut SliceWriter<'_>>,
    ) -> Result<bool, MethodError> {
        Err(MethodError::NOT_IMPLEMENTED)
    }

    /// Checks the bare bytes supplied by a backing for a property.
    ///
    /// # Errors
    ///
    /// The backing's value violates the property's wire type or class constraints.
    fn validate_backed_value(&self, _id: PropertyId, _bytes: &[u8]) -> Result<(), MethodError> {
        Ok(())
    }

    /// Reads the synchronous backing for an internal property read.
    ///
    /// # Errors
    ///
    /// A backing, validation, or marshalling error.
    fn read_backed_property(
        &self,
        id: PropertyId,
        backing: &dyn PropertyBacking,
        out: &mut dyn Writer,
    ) -> Result<(), MethodError> {
        backing.read(self.object_number(), id, out)
    }

    /// Validates class-specific constraints before an injection or explicit notification.
    /// The callback checks for pending Sets on this object across all sessions.
    ///
    /// # Errors
    ///
    /// A rejected value or an error reading a related property.
    fn validate_property_injection(
        &self,
        _id: PropertyId,
        _bytes: &[u8],
        _backing: Option<&dyn PropertyBacking>,
        _has_pending_set: &dyn Fn(PropertyId) -> bool,
    ) -> Result<(), MethodError> {
        Ok(())
    }

    /// Updates dependent state after an injection or explicit notification has
    /// validated the reported value.
    fn property_injected(&mut self, _id: PropertyId, _bytes: &[u8]) {}

    /// Reconciles dependent state after a backing applies a write. The prefix
    /// contains up to two bytes from the event's readback, or is absent if it failed.
    /// An Ok result gives the Set status and allows the event to be published.
    /// The hook can also emit changes to dependent properties.
    ///
    /// # Errors
    ///
    /// An error reports invalid readback and suppresses the event.
    fn reconcile_backed_property(
        &mut self,
        _id: PropertyId,
        _prefix: Option<&[u8]>,
        _backing: &dyn PropertyBacking,
        _events: &mut dyn EventSink,
    ) -> Result<OcaStatus, MethodError> {
        Ok(OcaStatus::Ok)
    }

    /// Reconciles dependent state when the source of property values changes.
    fn property_backing_changed(
        &mut self,
        _previous: Option<&dyn PropertyBacking>,
        _current: Option<&dyn PropertyBacking>,
    ) {
    }

    /// Returns whether reads can use the installed backing for this property.
    /// External change publication still reads the backing to reconcile its value.
    ///
    /// # Errors
    ///
    /// A property value is unavailable until reconciliation.
    fn use_backing_for_read(&self, _id: PropertyId) -> Result<bool, MethodError> {
        Ok(true)
    }

    /// Checks class-specific invariants when the object enters a device tree.
    ///
    /// # Errors
    ///
    /// The status that describes invalid initial property state.
    fn validate_initial_state(&self) -> Result<(), OcaStatus> {
        Ok(())
    }

    /// The static description of this object's class. Comes from [`OcaRoot`].
    fn class(&self) -> &'static ClassDef {
        self.root().class()
    }

    /// This object's number, unique within the device.
    fn object_number(&self) -> ONo {
        self.root().object_number()
    }

    /// This object's role within its containing block.
    fn role(&self) -> crate::Role {
        self.root().role()
    }

    /// The block containing this object, or [`ONo::NONE`] for a manager or the root block.
    fn owner(&self) -> ONo {
        self.root().owner()
    }

    /// The object's current lock level.
    fn lock_state(&self) -> LockState {
        self.root().lock().state()
    }
}

impl fmt::Debug for dyn OcaObject + '_ {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OcaObject")
            .field("ono", &self.object_number())
            .field("class", &self.class().name)
            .field("role", &self.role())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_errors_map_to_wire_statuses() {
        let cases = [
            (
                CodecError::Truncated {
                    needed: 4,
                    available: 1,
                },
                OcaStatus::ParameterError,
            ),
            (CodecError::TrailingBytes(3), OcaStatus::ParameterError),
            (CodecError::InvalidUtf8, OcaStatus::BadFormat),
            (
                CodecError::InvalidEnumValue {
                    type_name: "OcaLockState",
                    value: 9,
                },
                OcaStatus::BadFormat,
            ),
            (
                CodecError::BufferFull {
                    needed: 8,
                    available: 0,
                },
                OcaStatus::BufferOverflow,
            ),
            (CodecError::BadSync(0), OcaStatus::DeviceError),
        ];
        for (error, expected) in cases {
            assert_eq!(MethodError::from(error).status(), expected);
        }
    }

    #[test]
    fn ok_is_never_smuggled_through_the_error_channel() {
        assert_eq!(
            MethodError::new(OcaStatus::Ok).status(),
            OcaStatus::DeviceError
        );
        assert_eq!(
            MethodError::from(OcaStatus::Locked).status(),
            OcaStatus::Locked
        );
    }

    #[test]
    fn invoked_constructors() {
        assert_eq!(Invoked::ok(0), Invoked::NONE);
        assert_eq!(
            Invoked::with_status(OcaStatus::PartiallySucceeded, 1),
            Invoked::Completed {
                status: OcaStatus::PartiallySucceeded,
                params: 1
            }
        );
    }
}
