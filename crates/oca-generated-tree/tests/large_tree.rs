//! Exercise the large generated Device through its wire-facing runtime.

use oca_codec::generated::OcaBlockMember;
use oca_codec::{
    Decode, Encode, Message, OcaListRef, Ocp1Command, Ocp1Parameters, Pdu, PduRef, Reader,
};
use oca_core::{SessionId, METHOD_GET_ACTION_OBJECTS_RECURSIVE};
use oca_device::{
    Device, DeviceBuffers, KeepAliveConfig, Millis, Session, SubscriptionRegistry, Transmit,
};
use oca_types::{Handle, OcaStatus, ONO_ROOT_BLOCK};

#[allow(dead_code)]
mod large {
    include!(concat!(env!("OUT_DIR"), "/large_tree.rs"));
}

#[derive(Default)]
struct Wire(Vec<Vec<u8>>);

impl Transmit for Wire {
    fn transmit(&mut self, _: SessionId, pdu: &[u8]) {
        self.0.push(pdu.to_vec());
    }
}

fn recursive_members(buffers: usize) -> Vec<u8> {
    // This test also exercises the safe by-value generated constructor. The FFI
    // uses separate in-place construction, which the C/Zephyr harnesses exercise.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let registry: SubscriptionRegistry = SubscriptionRegistry::new();
            let mut objects = large::DeviceObjects::new(&registry);
            let mut refs = objects.as_mut_array();
            let mut nodes = large::NODES.to_vec();
            let mut storage = vec![0; buffers];
            let mut device = Device::build(
                &mut nodes,
                &mut refs,
                &registry,
                DeviceBuffers::split(&mut storage).unwrap(),
            )
            .unwrap();
            let mut framing = vec![0; large::SESSION_BUFFER];
            let mut session = Session::new(
                device.open_session(),
                &mut framing,
                KeepAliveConfig::DEFAULT,
                Millis::ZERO,
            );
            let mut wire = Wire::default();
            let request = Ocp1Command::new(
                true,
                Handle::new(1),
                ONO_ROOT_BLOCK,
                METHOD_GET_ACTION_OBJECTS_RECURSIVE,
                Ocp1Parameters::EMPTY,
            );
            let frame = PduRef::single(&request).encode_to_vec().unwrap();
            assert!(device
                .feed(&mut session, &frame, Millis::ZERO, &mut wire)
                .is_open());
            assert_eq!(wire.0.len(), 1);
            wire.0.pop().unwrap()
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn the_generated_parameter_region_holds_the_complete_recursive_member_list() {
    assert_eq!(large::OBJECT_COUNT, 3003);
    let frame = recursive_members(large::DEVICE_BUFFER);
    let pdu = Pdu::decode(&mut Reader::new(&frame)).unwrap();
    let Message::Response(response) = pdu.messages().next().unwrap().unwrap() else {
        panic!("expected a Response");
    };
    assert_eq!(response.status, OcaStatus::Ok);
    assert_eq!(response.parameters.count(), 1);
    let payload = response.parameters.data();
    let parameters = large::DEVICE_BUFFER - large::DEVICE_BUFFER / 8 - large::DEVICE_BUFFER / 2;
    assert!(payload.len() <= parameters);
    assert_eq!(payload.len(), 58_802);
    let members = OcaListRef::<OcaBlockMember>::decode_exact(payload).unwrap();
    assert_eq!(members.len(), 3000);
    for (member, ono) in members.iter().zip(4096..=7095) {
        assert_eq!(member.unwrap().member_object_identification.o_no, ono);
    }
}

#[test]
fn insufficient_marshalling_storage_returns_buffer_overflow_without_a_partial_list() {
    let frame = recursive_members(1024);
    let pdu = Pdu::decode(&mut Reader::new(&frame)).unwrap();
    let Message::Response(response) = pdu.messages().next().unwrap().unwrap() else {
        panic!("expected a Response");
    };
    assert_eq!(response.status, OcaStatus::BufferOverflow);
    assert_eq!(response.parameters, Ocp1Parameters::EMPTY);
}
