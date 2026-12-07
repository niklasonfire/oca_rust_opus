//! `OcaDeviceManager`'s hand-written bodies and the descriptive state behind them.
//!
//! Four of the device manager's methods cannot be generated from a property table:
//!
//! * **`GetManagers` (`3.19`)** is not backed by stored state at all. The list of managers
//!   *is* the object tree, so the body reads [`Topology`](oca_core::Topology) and marshals
//!   what it finds. Storing a copy would be a second source of truth that drifts.
//! * **`GetManufacturer` (`3.21`)**, **`GetProduct` (`3.22`)** and
//!   **`GetOperationalState` (`3.23`)** return AES70 structs whose fields are borrowed
//!   strings (`OcaManufacturer<'a>`, `OcaProduct<'a>`). A class cannot store one; it
//!   stores the text and builds the borrowed view at encode time. [`DeviceIdentity`] is
//!   that storage.
//!
//! Everything else on `OcaDeviceManager` — `GetOcaVersion`, `GetSerialNumber`,
//! `GetDeviceName`/`SetDeviceName`, `GetState`, `GetMessage`/`SetMessage`, … — is an
//! ordinary property accessor and is generated.

use oca_codec::{
    Encode, OcaBlob, OcaBlobFixedLen, OcaDeviceOperationalState, OcaManagerDescriptor,
    OcaManufacturer, OcaProduct, OcaString, Reader, Writer,
};
use oca_core::{CallContext, Invoked, MethodResult};
use oca_types::OcaDeviceGenericState;

use crate::generated::objects::OcaDeviceManager;
use crate::storage::Text;

/// Capacity of one descriptive string on [`DeviceIdentity`].
pub const IDENTITY_TEXT: usize = 64;

/// The descriptive text `GetManufacturer`, `GetProduct` and `GetOperationalState` report.
///
/// Public fields: a device description is configuration, not behaviour, so the YAML
/// factory fills this in directly rather than through nineteen setters.
#[derive(Clone, Copy, Debug)]
pub struct DeviceIdentity {
    /// `OcaManufacturer.Name`.
    pub manufacturer_name: Text<IDENTITY_TEXT>,
    /// `OcaManufacturer.OrganizationID` — a three-byte IEEE OUI.
    pub organization_id: [u8; 3],
    /// `OcaManufacturer.Website`.
    pub manufacturer_website: Text<IDENTITY_TEXT>,
    /// `OcaManufacturer.BusinessContact`.
    pub business_contact: Text<IDENTITY_TEXT>,
    /// `OcaManufacturer.TechnicalContact`.
    pub technical_contact: Text<IDENTITY_TEXT>,
    /// `OcaProduct.Name`.
    pub product_name: Text<IDENTITY_TEXT>,
    /// `OcaProduct.ModelID`.
    pub model_id: Text<IDENTITY_TEXT>,
    /// `OcaProduct.RevisionLevel`.
    pub revision_level: Text<IDENTITY_TEXT>,
    /// `OcaProduct.BrandName`.
    pub brand_name: Text<IDENTITY_TEXT>,
    /// `OcaProduct.UUID`.
    pub uuid: Text<IDENTITY_TEXT>,
    /// `OcaProduct.Description`.
    pub description: Text<IDENTITY_TEXT>,
    /// `OcaDeviceOperationalState.Generic`.
    pub operational_state: OcaDeviceGenericState,
}

impl DeviceIdentity {
    /// Empty strings, a zero OUI, and `NormalOperation`.
    ///
    /// A device that never fills this in still answers all three methods successfully with
    /// empty fields, which is what AES70.js expects of an unconfigured device — the
    /// alternative, `NotImplemented`, makes AES70 Explorer render the device without a
    /// name.
    pub const DEFAULT: DeviceIdentity = DeviceIdentity {
        manufacturer_name: Text::EMPTY,
        organization_id: [0, 0, 0],
        manufacturer_website: Text::EMPTY,
        business_contact: Text::EMPTY,
        technical_contact: Text::EMPTY,
        product_name: Text::EMPTY,
        model_id: Text::EMPTY,
        revision_level: Text::EMPTY,
        brand_name: Text::EMPTY,
        uuid: Text::EMPTY,
        description: Text::EMPTY,
        operational_state: OcaDeviceGenericState::NormalOperation,
    };

    /// The borrowed `OcaManufacturer` view of this state.
    #[must_use]
    pub fn manufacturer(&self) -> OcaManufacturer<'_> {
        OcaManufacturer {
            name: self.manufacturer_name.as_oca_string(),
            organization_id: OcaBlobFixedLen(self.organization_id),
            website: self.manufacturer_website.as_oca_string(),
            business_contact: self.business_contact.as_oca_string(),
            technical_contact: self.technical_contact.as_oca_string(),
        }
    }

    /// The borrowed `OcaProduct` view of this state.
    #[must_use]
    pub fn product(&self) -> OcaProduct<'_> {
        OcaProduct {
            name: self.product_name.as_oca_string(),
            model_id: self.model_id.as_oca_string(),
            revision_level: self.revision_level.as_oca_string(),
            brand_name: self.brand_name.as_oca_string(),
            uuid: self.uuid.as_oca_string(),
            description: self.description.as_oca_string(),
        }
    }

    /// The borrowed `OcaDeviceOperationalState` view of this state.
    ///
    /// `Details` is always empty: it is a manufacturer-defined blob and this stack defines
    /// none.
    #[must_use]
    pub fn operational_state(&self) -> OcaDeviceOperationalState<'static> {
        OcaDeviceOperationalState {
            generic: self.operational_state,
            details: OcaBlob(&[]),
        }
    }
}

impl Default for DeviceIdentity {
    fn default() -> Self {
        DeviceIdentity::DEFAULT
    }
}

/// `GetManagers` — method `3.19`. Returns `OcaList<OcaManagerDescriptor>`.
///
/// Derived from the object tree rather than from stored state: a manager is any object
/// whose class derives from `OcaManager` (`1.3`), which
/// [`Node::is_manager`](oca_core::Node::is_manager) already decides. The descriptor's
/// `Name` is the object's role, which is the only human-readable name a manager has.
///
/// # Errors
///
/// A marshalling status if the response does not fit the output buffer.
pub fn get_managers(
    _object: &mut OcaDeviceManager,
    cx: &mut CallContext<'_>,
    _params: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    let topology = cx.topology();
    let count = topology.nodes().iter().filter(|n| n.is_manager()).count();
    let count = u16::try_from(count).map_err(|_| oca_core::MethodError::DEVICE_ERROR)?;
    count.encode(&mut *out)?;
    for node in topology.nodes().iter().filter(|n| n.is_manager()) {
        let role = node.role();
        let descriptor = OcaManagerDescriptor {
            object_number: node.object_number().get(),
            name: OcaString(role.as_str()),
            class_id: node.class().class_id,
            class_version: node.class().class_version.get(),
        };
        descriptor.encode(&mut *out)?;
    }
    Ok(Invoked::ok(1))
}

/// `GetManufacturer` — method `3.21`.
///
/// # Errors
///
/// A marshalling status.
pub fn get_manufacturer(
    object: &mut OcaDeviceManager,
    _cx: &mut CallContext<'_>,
    _params: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    object.identity.manufacturer().encode(&mut *out)?;
    Ok(Invoked::ok(1))
}

/// `GetProduct` — method `3.22`.
///
/// # Errors
///
/// A marshalling status.
pub fn get_product(
    object: &mut OcaDeviceManager,
    _cx: &mut CallContext<'_>,
    _params: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    object.identity.product().encode(&mut *out)?;
    Ok(Invoked::ok(1))
}

/// `GetOperationalState` — method `3.23`.
///
/// # Errors
///
/// A marshalling status.
pub fn get_operational_state(
    object: &mut OcaDeviceManager,
    _cx: &mut CallContext<'_>,
    _params: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    object.identity.operational_state().encode(&mut *out)?;
    Ok(Invoked::ok(1))
}
