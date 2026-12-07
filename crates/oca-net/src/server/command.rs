//! Commands submitted from outside the thread that owns the device.

use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use oca_device::oca_core::{Completion, CompletionError, CompletionTicket};
use oca_device::oca_types::{ONo, OcaStatus, PropertyId};
use oca_device::{Device, FanoutCounts, Transmit};

use super::shared::{Shared, ShutdownPhase};

#[derive(Clone, Debug)]
pub(super) struct CommandSender {
    pub(super) shared: Arc<Shared>,
    commands: Sender<RuntimeCommand>,
}

impl CommandSender {
    pub(super) fn channel(shared: Arc<Shared>) -> (Self, Receiver<RuntimeCommand>) {
        let (commands, inbox) = mpsc::channel();
        (Self { shared, commands }, inbox)
    }

    fn submit<T>(
        &self,
        command: impl FnOnce(Sender<T>) -> Option<RuntimeCommand>,
    ) -> Result<Receiver<T>, RuntimeStopped> {
        if self.shared.shutdown_phase() == ShutdownPhase::Closing {
            return Err(RuntimeStopped);
        }
        let (finished, receipt) = mpsc::channel();
        if let Some(command) = command(finished) {
            self.commands.send(command).map_err(|_| RuntimeStopped)?;
            self.shared.wake();
        }
        Ok(receipt)
    }
}

/// A `Send + Sync + Clone` handle for completing a command on the device thread.
#[derive(Clone, Debug)]
pub struct CompletionHandle(pub(super) CommandSender);

impl CompletionHandle {
    /// Enqueues a completion, copies any value bytes, and wakes the device thread.
    ///
    /// The returned receiver reports the device's result. It receives
    /// [`CompletionError`] for an expired ticket, and disconnects if the server
    /// stops before processing this request. The caller can wait on another thread
    /// or check without blocking, including from a backing callback.
    ///
    /// Send tickets to the runtime that issued them and retire expired work
    /// promptly when a session closes. Submissions remain nonblocking and have
    /// no queue quota, so keep a fixed number of outstanding receipts per
    /// producer and let them resolve before submitting more work.
    ///
    /// # Errors
    ///
    /// [`RuntimeStopped`] once the server starts closing connections or its command
    /// channel disconnects.
    pub fn complete(
        &self,
        ticket: CompletionTicket,
        result: Completion<'_>,
    ) -> Result<Receiver<Result<(), CompletionError>>, RuntimeStopped> {
        self.0.submit(|finished| {
            let result = match result {
                Completion::Value(value) => OwnedCompletion::Value(value.to_vec()),
                Completion::Status(status) => OwnedCompletion::Status(status),
            };
            Some(RuntimeCommand::Complete {
                ticket,
                result,
                finished,
            })
        })
    }
}

const MAX_IN_FLIGHT_INJECTIONS: usize = 32;

/// Releases capacity on processing, send failure, or shutdown dropping the inbox.
#[derive(Debug)]
pub(super) struct InjectionPermit(Arc<Shared>);

impl InjectionPermit {
    fn acquire(shared: &Arc<Shared>) -> Option<Self> {
        shared
            .in_flight_injections
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < MAX_IN_FLIGHT_INJECTIONS).then_some(count + 1)
            })
            .ok()?;
        Some(Self(Arc::clone(shared)))
    }
}

impl Drop for InjectionPermit {
    fn drop(&mut self) {
        self.0.in_flight_injections.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A `Send + Sync + Clone` handle for injecting property changes on the device thread.
#[derive(Clone, Debug)]
pub struct InjectionHandle(pub(super) CommandSender);

impl InjectionHandle {
    /// Copies a bare OCP.1 value into a runtime command and wakes the device thread.
    ///
    /// The receipt reports the result of [`Device::inject_property_changed`],
    /// including the fan-out counts. It disconnects if the server stops before
    /// processing this request. For a backed property, make the value available to
    /// the backing before submitting and keep it current until the receipt arrives.
    ///
    /// The runtime admits up to 32 in-flight injections across all handles. If
    /// that limit is reached, the receipt immediately contains
    /// [`OcaStatus::Busy`] and no value is copied or queued. Submit at the
    /// pace of receipts or retry a busy submission with the latest value.
    /// Size each submitted value for the device's event scratch. A backing
    /// callback on the device thread must handle the receipt without blocking.
    ///
    /// # Errors
    ///
    /// [`RuntimeStopped`] once the server starts closing connections or its command
    /// channel disconnects.
    pub fn inject_property_changed(
        &self,
        ono: ONo,
        property: PropertyId,
        value: &[u8],
    ) -> Result<Receiver<Result<FanoutCounts, OcaStatus>>, RuntimeStopped> {
        self.0.submit(|finished| {
            let Some(permit) = InjectionPermit::acquire(&self.0.shared) else {
                let _ = finished.send(Err(OcaStatus::Busy));
                return None;
            };
            Some(RuntimeCommand::Inject {
                ono,
                property,
                value: value.to_vec(),
                finished,
                permit,
            })
        })
    }
}

/// The server can no longer accept a runtime command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RuntimeStopped;

impl fmt::Display for RuntimeStopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the device runtime has stopped")
    }
}

impl std::error::Error for RuntimeStopped {}

#[derive(Debug)]
pub(super) enum OwnedCompletion {
    Value(Vec<u8>),
    Status(OcaStatus),
}

#[derive(Debug)]
pub(super) enum RuntimeCommand {
    Complete {
        ticket: CompletionTicket,
        result: OwnedCompletion,
        finished: Sender<Result<(), CompletionError>>,
    },
    Inject {
        ono: ONo,
        property: PropertyId,
        value: Vec<u8>,
        finished: Sender<Result<FanoutCounts, OcaStatus>>,
        permit: InjectionPermit,
    },
}

impl RuntimeCommand {
    pub(super) fn apply(self, device: &mut Device<'_>, out: &mut dyn Transmit) {
        match self {
            Self::Complete {
                ticket,
                result,
                finished,
            } => {
                let result = match &result {
                    OwnedCompletion::Value(value) => Completion::Value(value),
                    OwnedCompletion::Status(status) => Completion::Status(*status),
                };
                let result = device.complete(ticket, result, out);
                let _ = finished.send(result);
            }
            Self::Inject {
                ono,
                property,
                value,
                finished,
                permit,
            } => {
                let result = device.inject_property_changed(ono, property, &value, out);
                drop(value);
                drop(permit);
                let _ = finished.send(result);
            }
        }
    }
}
