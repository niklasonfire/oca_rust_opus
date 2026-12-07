//! The optional source of property values during dispatch.

use core::fmt;
#[cfg(target_has_atomic = "32")]
use core::sync::atomic::{AtomicU32, Ordering};

#[cfg(feature = "alloc")]
use alloc::{collections::TryReserveError, vec::Vec};
use oca_codec::{CodecError, Encode, Ocp1Command, SliceWriter, Writer};
use oca_types::{Handle, ONo, OcaStatus, PropertyId};

use crate::injection::BackingValueCache;
use crate::{EventSink, MethodError, PropertyChangeType, SessionId, EVENT_PROPERTY_CHANGED};

/// Storage for selected properties of an OCA object.
///
/// Install a borrowed backing with [`ObjectTree::set_backings`](crate::ObjectTree::set_backings).
/// The object supplies its identity, topology, locks and the bounds of ranged properties.
/// The backing deals in bare OCP.1 property values. Callbacks run during dispatch and
/// should return promptly.
pub trait PropertyBacking {
    /// Returns whether this property uses the backing. Keep the selection consistent
    /// across reads and writes.
    fn backs(&self, ono: ONo, property: PropertyId) -> bool;

    /// Writes exactly one current value, encoded as the property's OCP.1 type.
    ///
    /// Dispatch uses this for readback after a successful Set. A read or marshalling
    /// failure suppresses the event. A class that requires readback to reconcile
    /// dependent state can report an error on the Set.
    /// Installing the backing with a cache also uses this to seed external injection
    /// baselines for mutable properties. Injection verifies the reported value using this
    /// synchronous read even if controller Gets use deferred completion.
    ///
    /// # Errors
    ///
    /// Returns the OCA error for an unavailable value or a marshalling failure.
    fn read(&self, ono: ONo, property: PropertyId, out: &mut dyn Writer)
        -> Result<(), MethodError>;

    /// Applies a synchronous write. The value bytes borrow the command.
    ///
    /// A successful write makes the effective value available to the next read.
    ///
    /// # Errors
    ///
    /// Returns the OCA error to report to the controller. The default returns
    /// [`MethodError::NOT_IMPLEMENTED`].
    fn write(
        &mut self,
        _ono: ONo,
        _property: PropertyId,
        _value: &[u8],
    ) -> Result<(), MethodError> {
        Err(MethodError::NOT_IMPLEMENTED)
    }

    /// Answers a controller's Get. Defaults to [`Self::read`].
    ///
    /// Return [`BackingResult::Pending`] without writing output or starting external
    /// work. Dispatch calls [`Self::deferred`] once it has reserved a slot.
    ///
    /// # Errors
    ///
    /// Returns the OCA error to report to the controller.
    fn read_command(
        &self,
        ono: ONo,
        property: PropertyId,
        out: &mut dyn Writer,
    ) -> Result<BackingResult, MethodError> {
        self.read(ono, property, out)?;
        Ok(BackingResult::Ready)
    }

    /// Answers a controller's validated Set. Defaults to [`Self::write`].
    ///
    /// Return [`BackingResult::Pending`] before applying the value or starting external
    /// work. Dispatch calls [`Self::deferred`] once it has reserved a slot.
    ///
    /// # Errors
    ///
    /// Returns the OCA error to report to the controller.
    fn write_command(
        &mut self,
        ono: ONo,
        property: PropertyId,
        value: &[u8],
    ) -> Result<BackingResult, MethodError> {
        self.write(ono, property, value)?;
        Ok(BackingResult::Ready)
    }

    /// Hands a reserved command to the backing. Move the ticket to whoever will
    /// complete the operation. Copy any Set bytes needed after this callback returns.
    ///
    /// For a successful deferred Set, make the effective value available to
    /// [`Self::read`] before completing the ticket.
    ///
    /// # Errors
    ///
    /// Returning an error invalidates the ticket and replies with the error status
    /// immediately. The default returns [`MethodError::NOT_IMPLEMENTED`].
    fn deferred(
        &mut self,
        _ono: ONo,
        _property: PropertyId,
        _operation: PendingProperty<'_>,
        _ticket: CompletionTicket,
    ) -> Result<(), MethodError> {
        Err(MethodError::NOT_IMPLEMENTED)
    }
}

/// How a property command was handled by its backing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackingResult {
    /// The operation succeeded synchronously.
    Ready,
    /// The operation needs a ticket before it can start.
    Pending,
}

/// The operation [`PropertyBacking::deferred`] is being asked to start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PendingProperty<'a> {
    /// Read the property's current value.
    Get,
    /// Apply these validated OCP.1 bytes, borrowed from the command.
    Set(&'a [u8]),
}

/// The eventual result of a deferred property command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Completion<'a> {
    /// A successful Get, with one encoded property value. Supply the bare value
    /// without range bounds or parameter framing.
    Value(&'a [u8]),
    /// A successful Set ([`OcaStatus::Ok`]) or an error for either command.
    Status(OcaStatus),
}

/// A single-use capability to finish a deferred command. Return it to the device
/// that issued it. Closing the original session invalidates the ticket.
///
/// ```compile_fail
/// # use oca_core::CompletionTicket;
/// fn duplicate(ticket: CompletionTicket) {
///     let copy = ticket.clone();
/// }
/// ```
#[must_use]
#[derive(Debug)]
pub struct CompletionTicket {
    slot: usize,
    generation: u64,
    #[cfg(target_has_atomic = "32")]
    table: u32,
}

/// A completion could not be matched to a live command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CompletionError;

impl fmt::Display for CompletionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("completion ticket is no longer pending on this device")
    }
}

impl core::error::Error for CompletionError {}

/// Default pending command capacity per object tree, shared across sessions.
///
/// Default construction stores these slots inline in every build. A command
/// that would defer once its tree's capacity is reached receives [`OcaStatus::Busy`].
pub const MAX_PENDING_COMMANDS: usize = 16;

#[derive(Clone, Copy, Debug)]
pub(crate) enum DeferredResponse {
    // Every generated range uses u16 or f32 bounds. Bare values stay with the backing.
    Get { bounds: [u8; 8], len: u8, count: u8 },
    Set,
}

impl DeferredResponse {
    pub(crate) fn get(bounds: Option<[&impl Encode; 2]>) -> Result<Self, MethodError> {
        let mut bytes = [0; 8];
        let mut writer = SliceWriter::new(&mut bytes);
        if let Some([min, max]) = bounds {
            min.encode(&mut writer)?;
            max.encode(&mut writer)?;
        }
        let len = writer.len() as u8;
        Ok(Self::Get {
            bounds: bytes,
            len,
            count: if bounds.is_some() { 3 } else { 1 },
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingCommand {
    pub(crate) session: SessionId,
    pub(crate) handle: Handle,
    pub(crate) response_required: bool,
    pub(crate) ono: ONo,
    pub(crate) property: PropertyId,
    pub(crate) response: DeferredResponse,
}

#[derive(Debug, Default)]
struct PendingSlot {
    generation: u64,
    command: Option<PendingCommand>,
}

#[cfg(feature = "alloc")]
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "the default table must stay inline"
)]
enum PendingSlots {
    Inline([PendingSlot; MAX_PENDING_COMMANDS]),
    Allocated(Vec<PendingSlot>),
}

#[cfg(feature = "alloc")]
impl Default for PendingSlots {
    fn default() -> Self {
        Self::Inline(Default::default())
    }
}

#[cfg(feature = "alloc")]
impl AsMut<[PendingSlot]> for PendingSlots {
    fn as_mut(&mut self) -> &mut [PendingSlot] {
        match self {
            Self::Inline(slots) => slots,
            Self::Allocated(slots) => slots.as_mut_slice(),
        }
    }
}

#[cfg(feature = "alloc")]
impl AsRef<[PendingSlot]> for PendingSlots {
    fn as_ref(&self) -> &[PendingSlot] {
        match self {
            Self::Inline(slots) => slots,
            Self::Allocated(slots) => slots.as_slice(),
        }
    }
}

#[cfg(not(feature = "alloc"))]
type PendingSlots = [PendingSlot; MAX_PENDING_COMMANDS];

#[derive(Debug, Default)]
pub(crate) struct PendingTable {
    slots: PendingSlots,
    #[cfg(target_has_atomic = "32")]
    id: u32,
}

impl PendingTable {
    pub(crate) fn has_pending_set(&self, ono: ONo, property: PropertyId) -> bool {
        self.slots.as_ref().iter().any(|slot| {
            slot.command.is_some_and(|command| {
                command.ono == ono
                    && command.property == property
                    && matches!(command.response, DeferredResponse::Set)
            })
        })
    }

    #[cfg(feature = "alloc")]
    pub(crate) fn try_with_capacity(capacity: usize) -> Result<Self, TryReserveError> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(capacity)?;
        slots.resize_with(capacity, PendingSlot::default);
        Ok(Self {
            slots: PendingSlots::Allocated(slots),
            #[cfg(target_has_atomic = "32")]
            id: 0,
        })
    }

    fn insert(&mut self, command: PendingCommand) -> Result<CompletionTicket, MethodError> {
        let (index, slot) = self
            .slots
            .as_mut()
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| slot.command.is_none() && slot.generation < u64::MAX)
            .ok_or(MethodError::new(OcaStatus::Busy))?;
        #[cfg(target_has_atomic = "32")]
        if self.id == 0 {
            static LAST_ID: AtomicU32 = AtomicU32::new(0);
            let previous = LAST_ID
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .map_err(|_| MethodError::new(OcaStatus::Busy))?;
            self.id = previous + 1;
        }
        slot.generation += 1;
        slot.command = Some(command);
        Ok(CompletionTicket {
            slot: index,
            generation: slot.generation,
            #[cfg(target_has_atomic = "32")]
            table: self.id,
        })
    }

    pub(crate) fn take(
        &mut self,
        ticket: CompletionTicket,
    ) -> Result<PendingCommand, CompletionError> {
        #[cfg(target_has_atomic = "32")]
        if ticket.table != self.id {
            return Err(CompletionError);
        }
        let slot = self
            .slots
            .as_mut()
            .get_mut(ticket.slot)
            .ok_or(CompletionError)?;
        if slot.generation != ticket.generation {
            return Err(CompletionError);
        }
        slot.command.take().ok_or(CompletionError)
    }

    pub(crate) fn release_session(&mut self, session: SessionId) {
        for slot in self.slots.as_mut() {
            if slot
                .command
                .is_some_and(|command| command.session == session)
            {
                slot.command = None;
            }
        }
    }
}

pub(crate) struct CommandDeferral<'a> {
    table: &'a mut PendingTable,
    session: SessionId,
    handle: Handle,
    response_required: bool,
    empty_parameters: bool,
    pub(crate) accepted: bool,
}

impl<'a> CommandDeferral<'a> {
    pub(crate) fn has_pending_set(&self, ono: ONo, property: PropertyId) -> bool {
        self.table.has_pending_set(ono, property)
    }

    pub(crate) fn new(
        table: &'a mut PendingTable,
        session: SessionId,
        command: &Ocp1Command<'_>,
    ) -> Self {
        Self {
            table,
            session,
            handle: command.handle,
            response_required: command.response_required,
            empty_parameters: command.parameters.count() == 0
                && command.parameters.data().is_empty(),
            accepted: false,
        }
    }

    pub(crate) fn start(
        &mut self,
        backing: &mut dyn PropertyBacking,
        ono: ONo,
        property: PropertyId,
        operation: PendingProperty<'_>,
        response: DeferredResponse,
    ) -> Result<(), MethodError> {
        if self.accepted {
            return Err(MethodError::INVALID_REQUEST);
        }
        if matches!(operation, PendingProperty::Get) && !self.empty_parameters {
            return Err(MethodError::PARAMETER_ERROR);
        }
        let ticket = self.table.insert(PendingCommand {
            session: self.session,
            handle: self.handle,
            response_required: self.response_required,
            ono,
            property,
            response,
        })?;
        let index = ticket.slot;
        if let Err(error) = backing.deferred(ono, property, operation, ticket) {
            self.table.slots.as_mut()[index].command = None;
            return Err(error);
        }
        self.accepted = true;
        Ok(())
    }
}

pub(crate) fn emit_backed_change(
    backing: &dyn PropertyBacking,
    ono: ONo,
    property: PropertyId,
    events: &mut dyn EventSink,
    scratch: &mut [u8],
    values: Option<&mut BackingValueCache>,
    reconcile: impl FnOnce(
        Option<&[u8]>,
        Option<&[u8]>,
        &dyn PropertyBacking,
        &mut dyn EventSink,
    ) -> Result<(OcaStatus, bool), MethodError>,
) -> Result<(), MethodError> {
    let mut out = ChangeReadback::new(scratch, property);
    let read = backing.read(ono, property, &mut out).is_ok();
    let reconciled = reconcile(
        read.then(|| out.prefix()),
        (read && out.fits).then(|| &out.out.written()[4..]),
        backing,
        events,
    );
    let payload = if read && reconciled.is_ok_and(|(_, publish)| publish) {
        out.finish()
    } else {
        None
    };
    if let Some(values) = values {
        if let Some(payload) =
            payload.filter(|_| reconciled.is_ok_and(|(status, _)| status.is_ok()))
        {
            values.record((ono, property), &payload[4..payload.len() - 1]);
        } else {
            values.forget((ono, property));
        }
    }
    if let Some(payload) = payload {
        events.emit(ono, EVENT_PROPERTY_CHANGED, payload);
    }
    reconciled.and_then(|(status, _)| {
        if status.is_ok() {
            Ok(())
        } else {
            Err(MethodError::new(status))
        }
    })
}

/// Preserves a wire count even if the full value will not fit the event buffer.
/// The class and the event use the same readback.
struct ChangeReadback<'a> {
    out: SliceWriter<'a>,
    fits: bool,
    prefix: [u8; 2],
    prefix_len: usize,
}

impl<'a> ChangeReadback<'a> {
    fn new(scratch: &'a mut [u8], property: PropertyId) -> Self {
        let mut out = SliceWriter::new(scratch);
        let fits = property.encode(&mut out).is_ok();
        Self {
            out,
            fits,
            prefix: [0; 2],
            prefix_len: 0,
        }
    }

    fn prefix(&self) -> &[u8] {
        &self.prefix[..self.prefix_len]
    }

    fn finish(mut self) -> Option<&'a [u8]> {
        if self.fits {
            self.out
                .write_u8(PropertyChangeType::CurrentChanged.as_u8())
                .ok()?;
            Some(self.out.into_written())
        } else {
            None
        }
    }
}

impl Writer for ChangeReadback<'_> {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError> {
        let copied = bytes.len().min(self.prefix.len() - self.prefix_len);
        self.prefix[self.prefix_len..self.prefix_len + copied].copy_from_slice(&bytes[..copied]);
        self.prefix_len += copied;
        if self.fits {
            self.fits = self.out.write_bytes(bytes).is_ok();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SET: PendingCommand = PendingCommand {
        session: SessionId::new(1),
        handle: Handle::new(17),
        response_required: true,
        ono: ONo::new(4096),
        property: PropertyId::new(4, 1),
        response: DeferredResponse::Set,
    };

    #[test]
    fn a_completed_ticket_is_rejected_if_presented_again() {
        let mut table = PendingTable::default();
        let ticket = table.insert(SET).unwrap();
        // Recreate the identity here to exercise the runtime check. Safe callers
        // cannot duplicate a CompletionTicket.
        let duplicate = CompletionTicket {
            slot: ticket.slot,
            generation: ticket.generation,
            #[cfg(target_has_atomic = "32")]
            table: ticket.table,
        };

        assert_eq!(table.take(ticket).unwrap().handle, SET.handle);
        assert!(matches!(table.take(duplicate), Err(CompletionError)));
    }

    #[cfg(target_has_atomic = "32")]
    #[test]
    fn a_ticket_from_another_table_cannot_claim_a_matching_slot_and_generation() {
        let mut first = PendingTable::default();
        let mut second = PendingTable::default();
        let first_ticket = first.insert(SET).unwrap();
        let second_ticket = second.insert(SET).unwrap();

        assert!(matches!(second.take(first_ticket), Err(CompletionError)));
        assert_eq!(second.take(second_ticket).unwrap().handle, SET.handle);
    }
}
