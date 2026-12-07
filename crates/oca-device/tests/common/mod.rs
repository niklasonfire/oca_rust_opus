//! A byte-level fake transport and the OCP.1 encoders the integration tests drive it with.
//!
//! Nothing here uses `oca-device`'s own encoders for the *inbound* direction: the tests
//! hand-build the controller's PDUs from the field layouts in
//! `docs/spec/controller-expectations.md` §3, so that a change to the codec's encoder
//! cannot silently move both sides of an assertion at once.

#![allow(dead_code)]

use oca_classes::manual::subscription::Subscriptions;
use oca_classes::{OcaBlock, OcaDeviceManager, OcaSubscriptionManager, OcaSwitch};
use oca_codec::{Message, MessageType, Pdu, Reader};
use oca_core::{Node, OcaObject, Role, SessionId};
use oca_device::{
    Device, DeviceBuffers, SubscriptionRegistry, Transmit, RECOMMENDED_DEVICE_BUFFER,
};
use oca_types::{ONo, OcaStatus};

/// The application object the tests drive: an `OcaSwitch` at the first legal ONo.
pub const SWITCH: ONo = ONo::new(4096);
/// The role it answers `GetRole` with.
pub const SWITCH_ROLE: &str = "Switch";
/// The root block, hard-coded by every controller.
pub const ROOT_BLOCK: ONo = ONo::new(100);
/// The subscription manager.
pub const SUBSCRIPTION_MANAGER: ONo = ONo::new(4);

/// A recording [`Transmit`]: every PDU the device produced, in order, with its
/// destination session.
#[derive(Default, Debug)]
pub struct Wire {
    pub sent: Vec<(SessionId, Vec<u8>)>,
}

impl Transmit for Wire {
    fn transmit(&mut self, session: SessionId, pdu: &[u8]) {
        self.sent.push((session, pdu.to_vec()));
    }
}

impl Wire {
    pub fn take(&mut self) -> Vec<(SessionId, Vec<u8>)> {
        core::mem::take(&mut self.sent)
    }

    pub fn is_empty(&self) -> bool {
        self.sent.is_empty()
    }

    /// Every PDU, decoded into the shape the assertions care about.
    pub fn frames(&self) -> Vec<Frame> {
        self.sent
            .iter()
            .map(|(session, bytes)| Frame::decode(*session, bytes))
            .collect()
    }
}

/// One outbound PDU, decoded.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Frame {
    KeepAlive {
        session: SessionId,
        millis: u32,
    },
    Response {
        session: SessionId,
        handle: u32,
        status: OcaStatus,
        count: u8,
        parameters: Vec<u8>,
    },
    Notification2 {
        session: SessionId,
        emitter: ONo,
        event: (u16, u16),
        data: Vec<u8>,
    },
    Notification1 {
        session: SessionId,
        target: ONo,
        context: Vec<u8>,
        emitter: ONo,
        data: Vec<u8>,
    },
    Other(MessageType),
}

impl Frame {
    #[allow(deprecated)]
    fn decode(session: SessionId, bytes: &[u8]) -> Frame {
        let pdu = Pdu::decode(&mut Reader::new(bytes)).expect("device emitted an invalid PDU");
        let message = pdu
            .messages()
            .next()
            .expect("device emitted an empty PDU")
            .expect("device emitted an undecodable message");
        match message {
            Message::KeepAlive(keepalive) => Frame::KeepAlive {
                session,
                millis: keepalive.as_millis(),
            },
            Message::Response(response) => Frame::Response {
                session,
                handle: response.handle.get(),
                status: response.status,
                count: response.parameters.count(),
                parameters: response.parameters.data().to_vec(),
            },
            Message::Notification2(notification) => Frame::Notification2 {
                session,
                emitter: notification.emitter,
                event: (notification.event.def_level, notification.event.index),
                data: notification.data.to_vec(),
            },
            Message::Notification1(notification) => Frame::Notification1 {
                session,
                target: notification.target,
                context: notification.context.to_vec(),
                emitter: notification.emitter,
                data: notification.parameters.to_vec(),
            },
            Message::Command(_) => Frame::Other(MessageType::Command),
        }
    }

    pub fn expect_response(&self) -> (u32, OcaStatus, u8, &[u8]) {
        match self {
            Frame::Response {
                handle,
                status,
                count,
                parameters,
                ..
            } => (*handle, *status, *count, parameters),
            other => panic!("expected a response, got {other:?}"),
        }
    }
}

// ---------------------------------------------------------------------------------
// Inbound PDU construction, straight from the wire layouts.
// ---------------------------------------------------------------------------------

/// One command a controller sends.
#[derive(Clone, Debug)]
pub struct Command {
    pub response_required: bool,
    pub handle: u32,
    pub target: ONo,
    pub method: (u16, u16),
    pub count: u8,
    pub parameters: Vec<u8>,
}

impl Command {
    pub fn rrq(handle: u32, target: ONo, method: (u16, u16)) -> Command {
        Command {
            response_required: true,
            handle,
            target,
            method,
            count: 0,
            parameters: Vec::new(),
        }
    }

    pub fn with_params(mut self, count: u8, parameters: Vec<u8>) -> Command {
        self.count = count;
        self.parameters = parameters;
        self
    }

    pub fn no_response(mut self) -> Command {
        self.response_required = false;
        self
    }

    fn encode(&self, out: &mut Vec<u8>) {
        // u32 CommandSize | u32 Handle | u32 TargetONo | u16 DefLevel | u16 MethodIndex
        // | u8 ParameterCount | parameters
        let size = 17 + self.parameters.len();
        out.extend_from_slice(&(size as u32).to_be_bytes());
        out.extend_from_slice(&self.handle.to_be_bytes());
        out.extend_from_slice(&self.target.get().to_be_bytes());
        out.extend_from_slice(&self.method.0.to_be_bytes());
        out.extend_from_slice(&self.method.1.to_be_bytes());
        out.push(self.count);
        out.extend_from_slice(&self.parameters);
    }
}

/// Wraps message bodies in an OCP.1 PDU. `PduSize` excludes the sync byte.
pub fn pdu(message_type: u8, count: u16, bodies: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + bodies.len());
    out.push(0x3B);
    out.extend_from_slice(&4u16.to_be_bytes());
    out.extend_from_slice(&((9 + bodies.len()) as u32).to_be_bytes());
    out.push(message_type);
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(bodies);
    out
}

/// A batch of commands in one PDU, exactly as the Explorer batches them.
pub fn commands_pdu(commands: &[Command]) -> Vec<u8> {
    assert!(!commands.is_empty());
    let response_required = commands[0].response_required;
    assert!(
        commands
            .iter()
            .all(|c| c.response_required == response_required),
        "a PDU is homogeneous; Ocp1Cmd and Ocp1CmdRrq cannot be batched together"
    );
    let mut bodies = Vec::new();
    for command in commands {
        command.encode(&mut bodies);
    }
    pdu(u8::from(response_required), commands.len() as u16, &bodies)
}

/// The controller's opening keep-alive: `KeepAlive(1 s)` in the two-byte form.
pub fn keepalive_seconds(seconds: u16) -> Vec<u8> {
    pdu(4, 1, &seconds.to_be_bytes())
}

/// `KeepAlive` in the four-byte (milliseconds) form.
pub fn keepalive_millis(millis: u32) -> Vec<u8> {
    pdu(4, 1, &millis.to_be_bytes())
}

/// `AddSubscription2` / `RemoveSubscription2` parameters:
/// `OcaEvent ‖ OcaNotificationDeliveryMode ‖ OcaBlob`.
pub fn subscription2_params(emitter: ONo, event: (u16, u16)) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&emitter.get().to_be_bytes());
    out.extend_from_slice(&event.0.to_be_bytes());
    out.extend_from_slice(&event.1.to_be_bytes());
    out.push(1); // OcaNotificationDeliveryMode::Normal
    out.extend_from_slice(&0u16.to_be_bytes()); // empty destination blob
    out
}

/// EV1 `AddSubscription` parameters:
/// `OcaEvent ‖ OcaMethod ‖ OcaBlob context ‖ mode ‖ OcaBlob destination`.
pub fn subscription1_params(
    emitter: ONo,
    event: (u16, u16),
    subscriber: (u32, u16, u16),
    context: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&emitter.get().to_be_bytes());
    out.extend_from_slice(&event.0.to_be_bytes());
    out.extend_from_slice(&event.1.to_be_bytes());
    out.extend_from_slice(&subscriber.0.to_be_bytes());
    out.extend_from_slice(&subscriber.1.to_be_bytes());
    out.extend_from_slice(&subscriber.2.to_be_bytes());
    out.extend_from_slice(&(context.len() as u16).to_be_bytes());
    out.extend_from_slice(context);
    out.push(1);
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

// ---------------------------------------------------------------------------------
// The device under test.
// ---------------------------------------------------------------------------------

/// Builds the conformance floor plus one `OcaSwitch` at ONo 4096 and runs `body`.
///
/// A closure rather than a constructor because the tree borrows the objects, the
/// subscription manager borrows the registry and the runtime borrows its buffers: every
/// one of those lives on this frame, which is exactly the shape a `no_std` device takes.
pub fn with_device<R>(body: impl FnOnce(&mut Device<'_>) -> R) -> R {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut manager = OcaDeviceManager::new();
    let mut subscriptions = OcaSubscriptionManager::new(Subscriptions::new(&registry));
    let mut root = OcaBlock::root_block();
    let mut switch = OcaSwitch::new(SWITCH, Role::new(SWITCH_ROLE), ROOT_BLOCK, true);
    switch.position_max = 4;
    switch.position_names.clear();
    for name in ["Off", "On", "Auto", "Standby"] {
        switch
            .position_names
            .push(oca_classes::storage::Text::new(name))
            .unwrap();
    }

    let mut objects: [&mut dyn OcaObject; 4] =
        [&mut manager, &mut subscriptions, &mut root, &mut switch];
    let mut nodes = [Node::UNSET; 4];
    let mut storage = [0u8; RECOMMENDED_DEVICE_BUFFER];
    let buffers = DeviceBuffers::split(&mut storage).unwrap();
    let mut device = Device::build(&mut nodes, &mut objects, &registry, buffers).unwrap();
    body(&mut device)
}
