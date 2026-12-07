//! A real server on a real socket, and a raw `TcpStream` controller to point at it.
//!
//! The inbound PDUs are hand-built from the field layouts in
//! `docs/spec/controller-expectations.md` §3 rather than through `oca-codec`'s encoders, so
//! that a change to the encoder cannot silently move both sides of an assertion at once.

#![allow(dead_code)]

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use oca_classes::manual::subscription::Subscriptions;
use oca_classes::{OcaBlock, OcaDeviceManager, OcaSubscriptionManager, OcaSwitch};
use oca_codec::{Message, Pdu, Reader};
use oca_core::{Node, OcaObject, Role};
use oca_device::{Device, DeviceBuffers, SubscriptionRegistry, RECOMMENDED_DEVICE_BUFFER};
use oca_net::{Server, ServerConfig, ServerHandle, ServerStats};
use oca_types::{ONo, OcaStatus};

/// The application object the tests drive: an `OcaSwitch` at the first legal ONo.
pub const SWITCH: ONo = ONo::new(4096);
/// The role it answers `GetRole` with.
pub const SWITCH_ROLE: &str = "Switch";
/// The root block, hard-coded by every controller.
pub const ROOT_BLOCK: ONo = ONo::new(100);
/// The subscription manager.
pub const SUBSCRIPTION_MANAGER: ONo = ONo::new(4);

/// `GetActionObjects`, aliased `GetMembers`.
pub const GET_ACTION_OBJECTS: (u16, u16) = (3, 5);
/// `AddSubscription2`.
pub const ADD_SUBSCRIPTION2: (u16, u16) = (3, 8);
/// `SetLockNoReadWrite`, aliased `LockTotal`.
pub const LOCK_TOTAL: (u16, u16) = (1, 3);
/// `Unlock`.
pub const UNLOCK: (u16, u16) = (1, 4);

/// The controller's opening keep-alive, verbatim off the wire
/// (`docs/spec/controller-expectations.md` §2a). The device's reply is byte-identical.
pub const GOLDEN_KEEPALIVE: [u8; 12] = [
    0x3b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0b, 0x04, 0x00, 0x01, 0x00, 0x01,
];

/// How long a client waits for a PDU before declaring the device broken.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------------
// The server under test
// ---------------------------------------------------------------------------------

/// What the device thread reports once [`Server::serve`] has returned.
#[derive(Debug)]
pub struct Report {
    /// The server's own counters.
    pub stats: ServerStats,
    /// Subscriptions still held after every session was closed.
    ///
    /// Non-zero means a disconnect failed to sweep its session's subscriptions — the half
    /// of `close_session` that is easiest to forget and hardest to see from the wire.
    pub subscriptions: usize,
}

/// A running server on an OS-assigned port, with a handle to stop it.
#[derive(Debug)]
pub struct TestServer {
    addr: SocketAddr,
    handle: ServerHandle,
    device_thread: Option<JoinHandle<Report>>,
}

impl TestServer {
    /// Starts a device on `127.0.0.1:0` and returns once it is accepting.
    pub fn start() -> TestServer {
        TestServer::with_config(|config| config)
    }

    /// As [`TestServer::start`], with the configuration adjusted first.
    pub fn with_config(tweak: impl FnOnce(ServerConfig) -> ServerConfig) -> TestServer {
        let config = tweak(ServerConfig::new(SocketAddr::from(([127, 0, 0, 1], 0))));
        let server = Server::bind(config).expect("could not bind the test listener");
        let addr = server.local_addr();
        let handle = server.handle();

        // The device is built on *this* thread's stack, exactly as an embedded main or the
        // factory CLI would build it, and borrowed by `serve` for the whole call.
        let device_thread = thread::spawn(move || {
            with_device(|device| {
                let stats = server.serve(device).expect("the server failed");
                Report {
                    stats,
                    subscriptions: device.registry().subscription_count(),
                }
            })
        });

        TestServer {
            addr,
            handle,
            device_thread: Some(device_thread),
        }
    }

    /// The address to point a controller at.
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// A clone of the server's control handle.
    pub fn handle(&self) -> ServerHandle {
        self.handle.clone()
    }

    /// A connected raw client, with `TCP_NODELAY` and a read timeout.
    pub fn connect(&self) -> Client {
        Client::connect(self.addr)
    }

    /// Stops the server and collects the device thread's report.
    pub fn shutdown(mut self) -> Report {
        self.handle.shutdown();
        self.device_thread
            .take()
            .expect("already shut down")
            .join()
            .expect("the device thread panicked")
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.shutdown();
        if let Some(thread) = self.device_thread.take() {
            let _unused = thread.join();
        }
    }
}

/// Builds the conformance floor plus one `OcaSwitch` at ONo 4096 and runs `body`.
///
/// A closure rather than a constructor because the tree borrows the objects, the
/// subscription manager borrows the registry and the runtime borrows its buffers.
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

// ---------------------------------------------------------------------------------
// The raw controller
// ---------------------------------------------------------------------------------

/// A raw `TcpStream` speaking OCP.1 by hand.
#[derive(Debug)]
pub struct Client {
    stream: TcpStream,
}

impl Client {
    /// Connects, with `TCP_NODELAY` and a read timeout so a failure is a failure and not a
    /// hung test.
    pub fn connect(addr: SocketAddr) -> Client {
        let stream = TcpStream::connect(addr).expect("could not connect to the device");
        stream.set_nodelay(true).unwrap();
        stream.set_read_timeout(Some(CLIENT_TIMEOUT)).unwrap();
        Client { stream }
    }

    /// Writes raw bytes.
    pub fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).expect("could not write");
        self.stream.flush().expect("could not flush");
    }

    /// Reads exactly one whole PDU, header-driven.
    ///
    /// `PduSize` excludes the `SyncVal`, so the whole frame is `1 + PduSize` bytes and the
    /// remainder after the 7-byte prefix is `PduSize - 6`.
    pub fn read_pdu(&mut self) -> Vec<u8> {
        let mut prefix = [0u8; 7];
        self.read_exact(&mut prefix).expect("expected a PDU");
        assert_eq!(prefix[0], 0x3B, "the device emitted a bad SyncVal");
        let pdu_size = u32::from_be_bytes([prefix[3], prefix[4], prefix[5], prefix[6]]) as usize;
        assert!(pdu_size >= 9, "the device emitted a runt PDU");
        let mut rest = vec![0u8; pdu_size - 6];
        self.read_exact(&mut rest).expect("truncated PDU");
        let mut whole = prefix.to_vec();
        whole.extend_from_slice(&rest);
        whole
    }

    /// The device's keep-alive, asserted to be the golden 12 bytes.
    pub fn expect_keepalive(&mut self) {
        let pdu = self.read_pdu();
        assert_eq!(
            pdu,
            GOLDEN_KEEPALIVE.to_vec(),
            "the device's keep-alive did not match the golden vector"
        );
    }

    /// Sends the opening `KeepAlive(1 s)` and requires the device's own back.
    ///
    /// This is the hard gate: AES70 Explorer sends no commands at all until it arrives.
    pub fn handshake(&mut self) {
        self.send(&GOLDEN_KEEPALIVE);
        self.expect_keepalive();
    }

    /// Reads PDUs until the response to `handle` arrives, skipping keep-alives and
    /// notifications — neither has any ordering relationship with a response.
    pub fn response(&mut self, handle: u32) -> Response {
        for _ in 0..64 {
            let bytes = self.read_pdu();
            let pdu = Pdu::decode(&mut Reader::new(&bytes)).expect("undecodable PDU");
            for message in pdu.messages() {
                if let Ok(Message::Response(response)) = message {
                    if response.handle.get() == handle {
                        return Response {
                            status: response.status,
                            count: response.parameters.count(),
                            parameters: response.parameters.data().to_vec(),
                        };
                    }
                }
            }
        }
        panic!("no response to handle {handle} in 64 PDUs");
    }

    /// Whether the device has closed this connection, within `timeout`.
    pub fn wait_for_close(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut scratch = [0u8; 256];
        while Instant::now() < deadline {
            match self.stream.read(&mut scratch) {
                Ok(0) => return true,
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) if error.kind() == ErrorKind::TimedOut => {}
                Err(_) => return true,
            }
        }
        false
    }

    fn read_exact(&mut self, into: &mut [u8]) -> Result<(), ()> {
        let mut filled = 0;
        while filled < into.len() {
            match self.stream.read(&mut into[filled..]) {
                Ok(0) => return Err(()),
                Ok(count) => filled += count,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Err(()),
            }
        }
        Ok(())
    }
}

/// One decoded `Ocp1Response`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Response {
    /// The status the device answered with.
    pub status: OcaStatus,
    /// How many parameters it claims.
    pub count: u8,
    /// The parameter block.
    pub parameters: Vec<u8>,
}

// ---------------------------------------------------------------------------------
// Inbound PDU construction, straight from the wire layouts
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
    /// An `Ocp1CmdRrq`: a command that requires a response.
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

    /// Attaches a parameter block.
    pub fn with_params(mut self, count: u8, parameters: Vec<u8>) -> Command {
        self.count = count;
        self.parameters = parameters;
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
    let mut bodies = Vec::new();
    for command in commands {
        command.encode(&mut bodies);
    }
    pdu(1, commands.len() as u16, &bodies)
}

/// One `Ocp1CmdRrq` in its own PDU.
pub fn command_pdu(command: Command) -> Vec<u8> {
    commands_pdu(&[command])
}

/// `AddSubscription2` parameters: `OcaEvent ‖ OcaNotificationDeliveryMode ‖ OcaBlob`.
pub fn subscription2_params(emitter: ONo, event: (u16, u16)) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&emitter.get().to_be_bytes());
    out.extend_from_slice(&event.0.to_be_bytes());
    out.extend_from_slice(&event.1.to_be_bytes());
    out.push(1); // OcaNotificationDeliveryMode::Normal
    out.extend_from_slice(&0u16.to_be_bytes()); // empty destination blob
    out
}

/// Retries `attempt` until it returns `true` or `timeout` elapses.
pub fn eventually(timeout: Duration, mut attempt: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if attempt() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
}
