#![forbid(unsafe_code)]
//! Serve two instances of the realistic device for the host conformance harness.

use std::io::{self, Write};
use std::sync::mpsc;

use oca_factory::{DeviceRuntime, DeviceSpec, NetworkConfig};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (shutdown, wait) = mpsc::channel();
    ctrlc::set_handler(move || {
        let _ = shutdown.send(());
    })?;

    let mut spec = DeviceSpec::from_yaml_str(include_str!("realistic.yaml"))?;
    spec.network = NetworkConfig {
        bind_address: Some("127.0.0.1".into()),
        port: 0,
        advertise_mdns: false,
        ..NetworkConfig::default()
    };
    spec.identity.name = "Rack Unit A".into();
    spec.identity.serial_number = "RU-A".into();
    let first = DeviceRuntime::start(spec.clone())?;

    spec.identity.name = "Rack Unit B".into();
    spec.identity.serial_number = "RU-B".into();
    let second = DeviceRuntime::start(spec)?;

    // Print both addresses together once both listeners have bound.
    let mut out = io::stdout().lock();
    writeln!(out, "{} {}", first.local_addr(), second.local_addr())?;
    out.flush()?;
    drop(out);

    wait.recv()?;
    first.stop()?;
    second.stop()?;
    Ok(())
}
