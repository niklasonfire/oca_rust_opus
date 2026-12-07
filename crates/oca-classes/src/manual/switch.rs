//! Keep the upper Position bound in sync with accepted PositionNames changes.

use oca_codec::{CodecError, Decode, Encode, OcaListRef, OcaString, Reader, SliceWriter, Writer};
use oca_core::{
    encode_property_changed, CallContext, EventSink, Invoked, MethodError, MethodResult, OcaObject,
    PropertyBacking, PropertyChangeType, EVENT_PROPERTY_CHANGED,
};
use oca_types::{OcaStatus, PropertyId};

use crate::generated::objects::OcaSwitch;
use crate::storage::{decode_text_list, List, Text};

const POSITION: PropertyId = PropertyId::new(4, 1);
const NAMES: PropertyId = PropertyId::new(4, 2);
type Names =
    List<Text<{ OcaSwitch::POSITION_NAMES_ITEM_CAPACITY }>, { OcaSwitch::POSITION_NAMES_CAPACITY }>;
type WireNames<'a> = OcaListRef<'a, OcaString<'a>>;

#[derive(Debug)]
pub(crate) enum PositionNamesSource {
    Normal,
    LocalFallback,
    Unavailable,
}

pub(crate) fn default_position_names() -> Names {
    let mut names = Names::new();
    let _ = names.push(Text::EMPTY);
    names
}

pub(crate) fn validate_initial_state(switch: &OcaSwitch) -> Result<(), OcaStatus> {
    let count = switch.position_names.len() as u16;
    if switch.position_min == 0 || switch.position_max != count {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    validate_count(switch, count, None).map_err(MethodError::status)
}

fn validate_count(
    switch: &OcaSwitch,
    count: u16,
    backing: Option<&dyn PropertyBacking>,
) -> Result<(), MethodError> {
    if count == 0 || count < switch.position_min {
        return Err(MethodError::OUT_OF_RANGE);
    }
    let ono = switch.object_number();
    let current = if let Some(backing) = backing.filter(|backing| backing.backs(ono, POSITION)) {
        let mut bytes = [0; 2];
        let mut out = SliceWriter::new(&mut bytes);
        backing.read(ono, POSITION, &mut out)?;
        u16::decode_exact(out.written())?
    } else {
        switch.position
    };
    if !(switch.position_min..=count).contains(&current) {
        return Err(MethodError::OUT_OF_RANGE);
    }
    Ok(())
}

pub(crate) fn set_position_names(
    switch: &mut OcaSwitch,
    cx: &mut CallContext<'_>,
    params: &mut Reader<'_>,
    _: &mut dyn Writer,
) -> MethodResult {
    if cx.parameter_count() != 1 {
        return Err(MethodError::PARAMETER_ERROR);
    }
    let ono = switch.object_number();
    let bytes = params.peek_rest();
    let count = validate_names(switch, bytes, cx.property_backing(), || {
        cx.has_pending_set(ono, POSITION)
    })?;
    if cx.set_backed_property_with::<WireNames<'_>>(
        ono,
        NAMES,
        params,
        |prefix, backing, events| reconcile_backed_property(switch, NAMES, prefix, backing, events),
    )? {
        return Ok(Invoked::NONE);
    }

    let names: Names = decode_text_list(params)?;
    cx.property_current_changed(ono, NAMES, &names)?;
    switch.position_names = names;
    switch.position_max = count;
    Ok(Invoked::NONE)
}

pub(crate) fn get_position_names(
    switch: &mut OcaSwitch,
    cx: &mut CallContext<'_>,
    _: &mut Reader<'_>,
    out: &mut dyn Writer,
) -> MethodResult {
    if !use_backing_for_read(switch, NAMES)? {
        switch.position_names.encode(out)?;
        return Ok(Invoked::ok(1));
    }
    cx.get_property_response(switch.object_number(), NAMES, &switch.position_names, out)
}

pub(crate) fn use_backing_for_read(
    switch: &OcaSwitch,
    id: PropertyId,
) -> Result<bool, MethodError> {
    if id != NAMES {
        return Ok(true);
    }
    match switch.position_names_source {
        PositionNamesSource::Normal => Ok(true),
        PositionNamesSource::LocalFallback => Ok(false),
        PositionNamesSource::Unavailable => Err(MethodError::DEVICE_ERROR),
    }
}

fn validate_names(
    switch: &OcaSwitch,
    bytes: &[u8],
    backing: Option<&dyn PropertyBacking>,
    position_set_pending: impl FnOnce() -> bool,
) -> Result<u16, MethodError> {
    let names = WireNames::decode_exact(bytes)?;
    // The OCP.1 list prefix is a u16.
    let count = names.len() as u16;
    validate_count(switch, count, backing)?;
    if count < switch.position_max && position_set_pending() {
        return Err(MethodError::OUT_OF_RANGE);
    }
    Ok(count)
}

pub(crate) fn validate_property_injection(
    switch: &OcaSwitch,
    id: PropertyId,
    bytes: &[u8],
    backing: Option<&dyn PropertyBacking>,
    has_pending_set: &dyn Fn(PropertyId) -> bool,
) -> Result<(), MethodError> {
    if id == NAMES {
        validate_names(switch, bytes, backing, || has_pending_set(POSITION))?;
    }
    Ok(())
}

pub(crate) fn property_injected(switch: &mut OcaSwitch, id: PropertyId, bytes: &[u8]) {
    if id == NAMES {
        // The injection has already decoded and validated the complete list.
        if let Ok(count) = u16::decode(&mut Reader::new(bytes)) {
            switch.position_max = count;
            switch.position_names_source = PositionNamesSource::Normal;
        }
    }
}

pub(crate) fn reconcile_backed_property(
    switch: &mut OcaSwitch,
    id: PropertyId,
    prefix: Option<&[u8]>,
    backing: &dyn PropertyBacking,
    events: &mut dyn EventSink,
) -> Result<OcaStatus, MethodError> {
    if id != NAMES {
        return Ok(OcaStatus::Ok);
    }
    let Some(count) = prefix.and_then(|bytes| u16::decode_exact(bytes).ok()) else {
        switch.position_names_source = PositionNamesSource::Unavailable;
        return Err(MethodError::DEVICE_ERROR);
    };
    switch.position_max = count;
    switch.position_names_source = PositionNamesSource::Normal;
    // The list was already applied by the backing. Publish it even if it
    // breaks the position range contract.
    if validate_count(switch, count, Some(backing)).is_err() {
        let ono = switch.object_number();
        if !backing.backs(ono, POSITION) && clamp_local_position(switch) {
            let mut payload = [0; 7];
            let mut out = SliceWriter::new(&mut payload);
            encode_property_changed(
                POSITION,
                &switch.position,
                PropertyChangeType::CurrentChanged,
                &mut out,
            )?;
            events.emit(ono, EVENT_PROPERTY_CHANGED, out.written());
        }
        return Ok(OcaStatus::DeviceError);
    }
    Ok(OcaStatus::Ok)
}

pub(crate) fn property_backing_changed(
    switch: &mut OcaSwitch,
    previous: Option<&dyn PropertyBacking>,
    current: Option<&dyn PropertyBacking>,
) {
    let ono = switch.object_number();
    let names = current.filter(|backing| backing.backs(ono, NAMES));
    if let Some(backing) = names {
        let mut prefix = ListCount::default();
        let result = backing
            .read(ono, NAMES, &mut prefix)
            .and_then(|()| {
                u16::decode_exact(&prefix.bytes[..prefix.len]).map_err(MethodError::from)
            })
            .and_then(|count| {
                validate_count(switch, count, Some(backing))?;
                Ok(count)
            });
        if let Ok(count) = result {
            switch.position_max = count;
            switch.position_names_source = PositionNamesSource::Normal;
            return;
        }
    }
    switch.position_names_source = if names.is_some() {
        PositionNamesSource::LocalFallback
    } else {
        PositionNamesSource::Normal
    };
    if names.is_some() || previous.is_some_and(|backing| backing.backs(ono, NAMES)) {
        switch.position_max = switch.position_names.len() as u16;
        clamp_local_position(switch);
    }
}

fn clamp_local_position(switch: &mut OcaSwitch) -> bool {
    if switch.position_min > switch.position_max {
        return false;
    }
    let position = switch
        .position
        .clamp(switch.position_min, switch.position_max);
    core::mem::replace(&mut switch.position, position) != position
}

#[derive(Default)]
struct ListCount {
    bytes: [u8; 2],
    len: usize,
}

impl Writer for ListCount {
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), CodecError> {
        let take = bytes.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + take].copy_from_slice(&bytes[..take]);
        self.len += take;
        Ok(())
    }
}
