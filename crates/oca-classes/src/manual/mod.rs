//! Hand-written method bodies, kept out of the generator's way.
//!
//! A generated class body is one of two things: read a stored property, or write one and
//! raise `PropertyChanged`. Anything that is neither — tree traversal, a struct assembled
//! from several fields, a request normalised across two protocol generations — lives here,
//! in a module `tools/generate_classes.py` never writes to. The generated cascade calls in
//! by path, so regenerating cannot clobber any of it.
//!
//! | Class | Methods | Module |
//! |---|---|---|
//! | `OcaBlock` | `GetActionObjects` (`3.5`), `GetActionObjectsRecursive` (`3.6`), `FindActionObjectsByRolePath` (`3.20`) | [`block`] |
//! | `OcaSwitch` | `GetPositionNames` (`4.5`), `SetPositionNames` (`4.6`) | `switch` |
//! | `OcaDeviceManager` | `GetManagers` (`3.19`), `GetManufacturer` (`3.21`), `GetProduct` (`3.22`), `GetOperationalState` (`3.23`) | [`device`] |
//! | `OcaSubscriptionManager` | `3.1`–`3.11`, both subscription generations | [`subscription`] |

pub mod block;
pub mod device;
pub mod subscription;
pub(crate) mod switch;
pub mod value;
