//! Release-mode measurements for a factory-built large Device and its TCP enumeration.

use std::env;
use std::hint::black_box;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use oca_classes::ALL_CLASSES;
use oca_codec::generated::OcaBlockMember;
use oca_codec::{
    Decode, Encode, Message, OcaListRef, Ocp1Command, Ocp1Parameters, Pdu, PduRef, Reader,
};
use oca_core::SessionId;
use oca_device::{Device, KeepAliveConfig, Millis, Session, Transmit, RECOMMENDED_SESSION_BUFFER};
use oca_factory::{with_device, DeviceSpec};
use oca_types::{ClassId, Handle, MethodId, ONo, OcaStatus};

const GET_ROLE: MethodId = MethodId::new(1, 5);
const GET_CLASS: MethodId = MethodId::new(1, 1);
const GET_MEMBERS_RECURSIVE: MethodId = MethodId::new(3, 6);
const FIND_ROLE_PATH: MethodId = MethodId::new(3, 20);
const ROOT: u32 = 100;
const HELLO: [u8; 12] = [0x3b, 0, 4, 0, 0, 0, 11, 4, 0, 1, 0, 60];

fn command(handle: u32, ono: u32, method: MethodId, count: u8, data: &[u8]) -> Vec<u8> {
    let command = Ocp1Command {
        handle: Handle::new(handle),
        target: ONo::new(ono),
        method,
        parameters: Ocp1Parameters::new(count, data).unwrap(),
        response_required: true,
    };
    PduRef::single(&command).encode_to_vec().unwrap()
}

#[derive(Default)]
struct ResponseSize(usize);

impl Transmit for ResponseSize {
    fn transmit(&mut self, _: SessionId, bytes: &[u8]) {
        self.0 = black_box(bytes).len();
    }
}

fn server_timings(device: &mut Device<'_>, selected: Option<&str>) {
    let mut framing = vec![0; RECOMMENDED_SESSION_BUFFER];
    let mut session = Session::new(
        device.open_session(),
        &mut framing,
        KeepAliveConfig::DEFAULT,
        Millis::ZERO,
    );
    let mut output = ResponseSize::default();
    device.feed(&mut session, &HELLO, Millis::ZERO, &mut output);
    let path = b"\0\x04\0\x08Group 60\0\x08Controls\0\x07Block 8\0\x05State\0\x1f";
    for (name, ono, method, count, data, iterations) in [
        ("root-members", ROOT, GET_MEMBERS_RECURSIVE, 0, &[][..], 100),
        (
            "inner-members",
            7046,
            GET_MEMBERS_RECURSIVE,
            0,
            &[][..],
            100,
        ),
        ("role-path", ROOT, FIND_ROLE_PATH, 2, &path[..], 1000),
        ("last-get", 7095, GET_ROLE, 0, &[][..], 10000),
    ] {
        if selected.is_some_and(|selected| selected != name) {
            continue;
        }
        let bytes = command(1, ono, method, count, data);
        let start = Instant::now();
        for _ in 0..iterations {
            device.feed(&mut session, &bytes, Millis::ZERO, &mut output);
        }
        println!(
            "{name}-ns={} {name}-bytes={}",
            start.elapsed().as_nanos() / iterations,
            output.0
        );
    }
    device.close_session(session.id());
}

struct Controller {
    socket: TcpStream,
    requests: u32,
    largest: usize,
}

impl Controller {
    fn receive(&mut self) -> Vec<u8> {
        let mut header = [0; 7];
        self.socket.read_exact(&mut header).unwrap();
        let size = u32::from_be_bytes(header[3..].try_into().unwrap()) as usize + 1;
        let mut pdu = vec![0; size];
        pdu[..7].copy_from_slice(&header);
        self.socket.read_exact(&mut pdu[7..]).unwrap();
        pdu
    }

    fn call(&mut self, ono: u32, method: MethodId, returns: u8) -> Vec<u8> {
        self.requests += 1;
        self.socket
            .write_all(&command(self.requests, ono, method, 0, &[]))
            .unwrap();
        loop {
            let frame = self.receive();
            let pdu = Pdu::decode(&mut Reader::new(&frame)).unwrap();
            let Message::Response(response) = pdu.messages().next().unwrap().unwrap() else {
                continue;
            };
            assert_eq!(response.handle, Handle::new(self.requests));
            assert_eq!(response.status, OcaStatus::Ok, "ONo {ono} {method:?}");
            assert_eq!(response.parameters.count(), returns);
            self.largest = self.largest.max(frame.len());
            return response.parameters.data().to_vec();
        }
    }

    fn read_properties(&mut self, ono: u32, class_id: ClassId) {
        self.call(ono, GET_CLASS, 1);
        self.call(ono, GET_ROLE, 1);
        let mut class = ALL_CLASSES
            .iter()
            .copied()
            .find(|class| class.class_id == class_id);
        assert!(class.is_some(), "unrecognized ClassID {class_id:?}");
        while let Some(def) = class {
            for (index, method) in def.methods.iter().enumerate() {
                if method.params == 0
                    && (method.name == "GetLabel"
                        || (method.name.starts_with("Get") && method.returns == 3))
                {
                    let id = MethodId::new(def.def_level, (index + 1).try_into().unwrap());
                    self.call(ono, id, method.returns);
                }
            }
            class = def.parent;
        }
    }
}

fn enumerate(address: &str) -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    let socket = TcpStream::connect(address)?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut controller = Controller {
        socket,
        requests: 0,
        largest: 0,
    };
    controller.socket.write_all(&HELLO)?;
    assert_eq!(controller.receive()[7], 4);
    let members = controller.call(ROOT, GET_MEMBERS_RECURSIVE, 1);
    let members = OcaListRef::<OcaBlockMember>::decode_exact(&members)?;
    for (ono, id) in [(1, &[1, 3, 1][..]), (4, &[1, 3, 4]), (100, &[1, 1, 3])] {
        controller.read_properties(ono, ClassId::new(id));
    }
    for member in members.iter() {
        let id = member?.member_object_identification;
        controller.read_properties(id.o_no, id.class_identification.class_id);
    }
    println!(
        "enum-us={} objects={} requests={} largest-response={}",
        start.elapsed().as_micros(),
        members.len() + 3,
        controller.requests,
        controller.largest
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [operation, address] if operation == "tcp" => enumerate(address),
        [operation, yaml, selected @ ..] if operation == "local" => {
            let start = Instant::now();
            let spec = DeviceSpec::from_path(yaml)?;
            with_device(&spec, |device| {
                println!(
                    "factory-us={} objects={}",
                    start.elapsed().as_micros(),
                    spec.object_count()
                );
                if selected.first().is_none_or(|name| name != "build") {
                    server_timings(device, selected.first().map(String::as_str));
                }
            })?;
            Ok(())
        }
        _ => Err("usage: measure_tree local YAML [OPERATION] | tcp ADDRESS".into()),
    }
}
