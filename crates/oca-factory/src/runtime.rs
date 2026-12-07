//! A device and its transport, started and stopped independently of other devices.

use std::fmt;
use std::io;
use std::net::{AddrParseError, IpAddr, SocketAddr};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use oca_core::{PropertyBacking, MAX_PENDING_COMMANDS};
use oca_net::{
    Advertisement, CompletionHandle, InjectionHandle, Server, ServerConfig, ServerError,
    ServerHandle, ServerStats,
};
use oca_types::ONo;

use crate::build::with_backed_device;
use crate::{BuildError, DeviceSpec, NetworkConfig};

/// Options applied when starting a device runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RuntimeOptions {
    /// Fixed number of deferred command slots shared by all Controller sessions.
    ///
    /// Defaults to [`MAX_PENDING_COMMANDS`], which uses the tree's inline storage. See
    /// [`ObjectTree::build_with_pending_capacity`](oca_core::ObjectTree::build_with_pending_capacity)
    /// for the supported range and behaviour at capacity.
    pub pending_command_capacity: usize,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self {
            pending_command_capacity: MAX_PENDING_COMMANDS,
        }
    }
}

impl RuntimeOptions {
    /// Sets the tree's pending command capacity before starting the runtime.
    ///
    /// The capacity is checked during startup.
    #[must_use]
    pub const fn with_pending_command_capacity(mut self, capacity: usize) -> Self {
        self.pending_command_capacity = capacity;
        self
    }
}

/// A running OCP.1 device. Dropping this handle stops the runtime and joins its thread.
#[derive(Debug)]
pub struct DeviceRuntime {
    server: ServerHandle,
    thread: Option<JoinHandle<Result<ServerStats, RuntimeError>>>,
}

impl DeviceRuntime {
    /// Builds the device on a dedicated thread and waits for its listener to bind.
    ///
    /// With mDNS enabled, registration has been queued when this returns. Discovery
    /// becomes available after the responder finishes probing.
    ///
    /// ```no_run
    /// use oca_factory::{DeviceIdentity, DeviceRuntime, DeviceSpec, NetworkConfig, RuntimeError};
    ///
    /// # fn main() -> Result<(), RuntimeError> {
    /// let runtime = DeviceRuntime::start(DeviceSpec {
    ///     identity: DeviceIdentity { name: "Monitor".into(), ..DeviceIdentity::default() },
    ///     network: NetworkConfig {
    ///         port: 0,
    ///         bind_address: Some("127.0.0.1".into()),
    ///         advertise_mdns: false,
    ///         ..NetworkConfig::default()
    ///     },
    ///     buffers: Default::default(),
    ///     objects: Vec::new(),
    /// })?;
    /// println!("listening on {}", runtime.local_addr());
    /// runtime.stop()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`RuntimeError`] if the address, tree, listener, advertisement or
    /// runtime thread could not be set up.
    pub fn start(spec: DeviceSpec) -> Result<Self, RuntimeError> {
        Self::start_with_backings(spec, Vec::new())
    }

    /// Starts a device with backings owned by its runtime thread.
    ///
    /// Each entry binds a backing to an object number. The first entry for a
    /// given number is used, and the backing chooses which of that object's
    /// properties it serves. Uses [`RuntimeOptions::default`].
    ///
    /// # Errors
    ///
    /// As [`Self::start`].
    pub fn start_with_backings(
        spec: DeviceSpec,
        backings: Vec<(ONo, Box<dyn PropertyBacking + Send>)>,
    ) -> Result<Self, RuntimeError> {
        Self::start_with_backings_and_options(spec, backings, RuntimeOptions::default())
    }

    /// Starts a device with owned backings and explicit runtime options.
    ///
    /// # Errors
    ///
    /// As [`Self::start_with_backings`], including [`RuntimeError::Build`] if the
    /// requested pending command table cannot be constructed.
    pub fn start_with_backings_and_options(
        spec: DeviceSpec,
        mut backings: Vec<(ONo, Box<dyn PropertyBacking + Send>)>,
        options: RuntimeOptions,
    ) -> Result<Self, RuntimeError> {
        let config = server_config(&spec.network)?;
        let (ready, bound) = mpsc::sync_channel(0);
        let thread = thread::Builder::new()
            .name("oca-device".into())
            .spawn(move || {
                // Build and drive the !Send Device on the same thread.
                with_backed_device(
                    &spec,
                    &mut backings,
                    options.pending_command_capacity,
                    |device| {
                        let server = Server::bind(config).map_err(RuntimeError::Server)?;
                        ready
                            .send(server.handle())
                            .map_err(|_| RuntimeError::ThreadExited)?;
                        server.serve(device).map_err(RuntimeError::Server)
                    },
                )
                .map_err(RuntimeError::Build)?
            })
            .map_err(RuntimeError::Spawn)?;

        match bound.recv() {
            Ok(server) => Ok(Self {
                server,
                thread: Some(thread),
            }),
            Err(_) => match join(thread) {
                Err(error) => Err(error),
                Ok(_) => Err(RuntimeError::ThreadExited),
            },
        }
    }

    /// The bound address, including the actual port if port 0 was requested.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.server.local_addr()
    }

    /// Returns the current number of open Controller sessions on this runtime.
    ///
    /// A connection counts once the server opens its session. Refused connections
    /// are excluded. The count falls on the next pump pass after TCP reports an
    /// orderly close or reset, normally within the default 200 ms poll interval.
    ///
    /// A session times out after the server receives no bytes from the Controller
    /// for three keepalive intervals. The default interval is one second when
    /// the Controller sends no keepalive or announces zero. Allow up to two
    /// poll intervals plus 1 ms after the timeout under normal scheduling.
    /// See [`ServerHandle::session_count`] for the server's timing rules.
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.server.session_count()
    }

    /// Returns a cloneable handle for completing this device's pending commands
    /// from another thread.
    #[must_use]
    pub fn completion_handle(&self) -> CompletionHandle {
        self.server.completion_handle()
    }

    /// Returns a cloneable handle for injecting property changes from another thread.
    #[must_use]
    pub fn injection_handle(&self) -> InjectionHandle {
        self.server.injection_handle()
    }

    /// Withdraws the DNS-SD advertisement before closing the listener and sessions.
    ///
    /// The withdrawal wait is capped at one second. The listener and Controller
    /// sessions stay active during that wait. Total stop time also includes
    /// acceptor exit, session and socket teardown, and thread joins. Closing the
    /// sockets wakes the TCP workers. Returns the final connection statistics.
    ///
    /// # Errors
    ///
    /// Returns an error if the TCP server failed or the runtime thread panicked.
    pub fn stop(mut self) -> Result<ServerStats, RuntimeError> {
        self.server.shutdown();
        join(self.thread.take().ok_or(RuntimeError::ThreadExited)?)
    }
}

impl Drop for DeviceRuntime {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.server.shutdown();
            let _ = join(thread);
        }
    }
}

fn join(
    thread: JoinHandle<Result<ServerStats, RuntimeError>>,
) -> Result<ServerStats, RuntimeError> {
    thread.join().map_err(|_| RuntimeError::ThreadExited)?
}

fn server_config(network: &NetworkConfig) -> Result<ServerConfig, RuntimeError> {
    let bind = match network.bind_address.as_deref() {
        Some(address) => address.parse().map_err(RuntimeError::Address)?,
        None => IpAddr::from([0, 0, 0, 0]),
    };
    let mut config = ServerConfig::new(SocketAddr::new(bind, network.port));
    if network.advertise_mdns {
        let mut advertisement = Advertisement::new(&network.mdns_name);
        advertisement
            .txt_records
            .clone_from(&network.mdns_txt_records);
        config = config.advertising(advertisement);
    }
    Ok(config)
}

/// A device runtime could not start or stopped with an error.
#[derive(Debug)]
#[non_exhaustive]
pub enum RuntimeError {
    /// The configured bind address is not an IPv4 or IPv6 address.
    Address(AddrParseError),
    /// The described tree could not be built.
    Build(BuildError),
    /// The TCP or discovery server failed.
    Server(ServerError),
    /// The runtime thread could not be created.
    Spawn(io::Error),
    /// The runtime thread exited unexpectedly.
    ThreadExited,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(error) => write!(f, "invalid bind address: {error}"),
            Self::Build(error) => error.fmt(f),
            Self::Server(error) => error.fmt(f),
            Self::Spawn(error) => write!(f, "could not start the device thread: {error}"),
            Self::ThreadExited => f.write_str("the device thread exited unexpectedly"),
        }
    }
}

impl std::error::Error for RuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Address(error) => Some(error),
            Self::Build(error) => Some(error),
            Self::Server(error) => Some(error),
            Self::Spawn(error) => Some(error),
            Self::ThreadExited => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_network_configs_keep_their_own_advertisement_settings() {
        let network = NetworkConfig {
            port: 0,
            bind_address: Some("::1".into()),
            mdns_name: "Stage Left".into(),
            mdns_txt_records: vec![("channel".into(), "left".into())],
            ..NetworkConfig::default()
        };
        let first = server_config(&network).unwrap();
        let second = server_config(&NetworkConfig {
            port: 65001,
            mdns_name: "Stage Right".into(),
            mdns_txt_records: vec![("serialNumber".into(), "1002".into())],
            ..network.clone()
        })
        .unwrap();

        assert_eq!(first.bind, "[::1]:0".parse().unwrap());
        assert_eq!(second.bind, "[::1]:65001".parse().unwrap());
        let first = first.advertise.unwrap();
        let second = second.advertise.unwrap();
        assert_eq!(first.instance_name, "Stage Left");
        assert_eq!(first.txt_records, [("channel".into(), "left".into())]);
        assert_eq!(second.instance_name, "Stage Right");
        assert_eq!(second.txt_records, [("serialNumber".into(), "1002".into())]);
        for advertisement in [first, second] {
            assert_eq!(
                advertisement.service_type,
                oca_net::discovery::ServiceType::oca_tcp()
            );
            assert_eq!(advertisement.oca_version, 4);
        }

        let disabled = server_config(&NetworkConfig {
            advertise_mdns: false,
            ..network
        })
        .unwrap();
        assert!(disabled.advertise.is_none());
    }
}
