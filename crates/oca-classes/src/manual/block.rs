//! `OcaBlock`'s hand-written enumeration and search methods.
//!
//! Block traversal is tree machinery, not class behaviour, so the marshalling itself lives
//! on [`Topology`](oca_core::Topology) in `oca-core` (ADR-0004 §5). These answers describe
//! block membership at dispatch time.
//! `ActionObjects` (property `3.2`) is a *view* of the object tree.
//!
//! # The two methods are not the same question
//!
//! * `GetActionObjects` (`3.5`, historically `GetMembers`) — the block's **direct**
//!   members, as `OcaList<OcaObjectIdentification>`.
//! * `GetActionObjectsRecursive` (`3.6`, historically `GetMembersRecursive`) — every
//!   object contained at **any depth**, as `OcaList<OcaBlockMember>`, each carrying its own
//!   container so the controller can rebuild the shape.
//!
//! AES70.js's `tests/device.js` gates every later test on both working, so a device that
//! implements only the flat one fails the whole suite from tree discovery onwards.

use oca_codec::{Decode, Encode, OcaListRef, OcaString, Reader, Writer};
use oca_core::{CallContext, Invoked, MethodError, MethodResult, Node, OcaObject};
use oca_types::generated::enums::OcaActionObjectSearchResultFlags as Flags;
use oca_types::{ONo, PropertyId};

use crate::generated::classes::{
    OCA_AGENT, OCA_APPLICATION_NETWORK, OCA_BLOCK, OCA_NETWORK_APPLICATION, OCA_NETWORK_INTERFACE,
    OCA_WORKER,
};
use crate::generated::objects::OcaBlock;

/// `GetActionObjects` — method `3.5`, alias `GetMembers`.
///
/// # Errors
///
/// A marshalling status if the member list does not fit the output buffer.
pub fn get_action_objects(
    object: &mut OcaBlock,
    cx: &mut CallContext<'_>,
    _params: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    let ono = object.root().object_number();
    cx.topology().encode_members(ono, &mut *out)?;
    Ok(Invoked::ok(1))
}

/// `GetActionObjectsRecursive` — method `3.6`, alias `GetMembersRecursive`.
///
/// # Errors
///
/// A marshalling status if the member list does not fit the output buffer.
pub fn get_action_objects_recursive(
    object: &mut OcaBlock,
    cx: &mut CallContext<'_>,
    _params: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    let ono = object.root().object_number();
    cx.topology().encode_members_recursive(ono, &mut *out)?;
    Ok(Invoked::ok(1))
}

/// `FindActionObjectsByRolePath` — method `3.20`, alias `FindObjectsByPath`.
///
/// The request path starts at this block. A selected ContainerPath is absolute
/// and ends at the match's owner. Unselected fields use zero or empty values in
/// the fixed AES70.js struct layout modelled in `docs/spec/datatypes.json`.
/// Unknown flag bits are ignored. A selected Label is empty if another session's
/// lock prevents reading the matched object.
///
/// # Errors
///
/// ParameterError for a wrong parameter count, truncated arguments or trailing
/// bytes. BadFormat for invalid UTF-8, an empty path or segment. An attempted
/// Label read propagates the backing's error status. Marshalling errors also
/// propagate.
pub fn find_action_objects_by_role_path(
    object: &mut OcaBlock,
    cx: &mut CallContext<'_>,
    params: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    const ALL_FLAGS: Flags = Flags::O_NO
        .union(Flags::CLASS_IDENTIFICATION)
        .union(Flags::CONTAINER_PATH)
        .union(Flags::ROLE)
        .union(Flags::LABEL);

    if cx.parameter_count() != 2 {
        return Err(MethodError::PARAMETER_ERROR);
    }
    let path = OcaListRef::<OcaString<'_>>::decode(params)?;
    let flags = Flags::decode(params)?;
    let flags = Flags::new(flags.bits() & ALL_FLAGS.bits());
    params.expect_exhausted()?;
    if path.is_empty()
        || path
            .iter()
            .any(|role| role.map_or(true, |r| r.as_str().is_empty()))
    {
        return Err(MethodError::BAD_FORMAT);
    }

    let topology = cx.topology();
    let found = topology
        .find_by_role_path(object.object_number(), path, &OCA_BLOCK.class_id)
        .filter(|node| is_action_object(node));
    out.write_u16(u16::from(found.is_some()))?;
    if let Some(node) = found {
        let ono = if flags.contains(Flags::O_NO) {
            node.object_number()
        } else {
            ONo::NONE
        };
        ono.encode(out)?;
        if flags.contains(Flags::CLASS_IDENTIFICATION) {
            node.class().class_id.encode(out)?;
            node.class().class_version.encode(out)?;
        } else {
            out.write_u16(0)?; // Empty ClassID
            out.write_u16(0)?; // ClassVersion
        }
        if flags.contains(Flags::CONTAINER_PATH) {
            topology.encode_container_path(node, out)?;
        } else {
            out.write_u16(0)?;
        }
        let role = node.role();
        let role = if flags.contains(Flags::ROLE) {
            role.as_str()
        } else {
            ""
        };
        OcaString::new(role).encode(out)?;
        let label = flags
            .contains(Flags::LABEL)
            .then(|| label_id(node))
            .flatten();
        let label_written = match label {
            Some(id) => cx.read_other_property(node.object_number(), id, out)?,
            None => false,
        };
        if !label_written {
            OcaString::new("").encode(out)?;
        }
    }
    Ok(Invoked::ok(1))
}

fn is_action_object(node: &Node) -> bool {
    [
        &OCA_WORKER,
        &OCA_AGENT,
        &OCA_APPLICATION_NETWORK,
        &OCA_NETWORK_APPLICATION,
        &OCA_NETWORK_INTERFACE,
    ]
    .iter()
    .any(|base| node.class().is_a(&base.class_id))
}

fn label_id(node: &Node) -> Option<PropertyId> {
    for class in node.class().lineage() {
        if let Some(index) = class
            .properties
            .iter()
            .position(|property| property.name == "Label")
        {
            return Some(PropertyId::new(
                class.def_level,
                u16::try_from(index + 1).ok()?,
            ));
        }
    }
    None
}
