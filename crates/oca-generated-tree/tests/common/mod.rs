//! Assembling the generated tree, the way ADR-0006's shim will assemble it.

use oca_device::{Device, DeviceBuffers, SubscriptionRegistry};
use oca_generated_tree::realistic;

/// Builds a [`Device`] out of the generated objects, the generated `Node` array and the
/// generated storage, runs `body` against it, and tears it down.
///
/// A closure rather than a constructor for the same reason `oca_factory::with_device` is
/// one: a `Device` borrows everything it touches from the caller's frame, so no value can
/// own one. On the target the frame is a `static` instead (ADR-0006); here it is this
/// function's.
pub fn with_generated_device<R>(body: impl FnOnce(&mut Device<'_>) -> R) -> R {
    let registry: SubscriptionRegistry = SubscriptionRegistry::new();
    let mut owned = realistic::DeviceObjects::new(&registry);
    let mut borrowed = owned.as_mut_array();
    let mut nodes = realistic::NODES;
    let mut storage = realistic::STORAGE;
    let buffers = DeviceBuffers::split(&mut storage)
        .expect("the generated DEVICE_BUFFER splits into usable regions");
    let mut device = Device::build(&mut nodes, &mut borrowed, &registry, buffers)
        .expect("the generated tree is a valid device");
    body(&mut device)
}
