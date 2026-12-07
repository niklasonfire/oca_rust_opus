//! Batched TCP property workload for the large-tree fixture.

use std::{
    collections::HashMap,
    env, fs,
    io::{BufReader, Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

use oca_classes::ALL_CLASSES;
use oca_codec::{
    generated::OcaBlockMember, Decode, Encode, Message, OcaListRef, Ocp1Command, Ocp1Parameters,
    Pdu, PduRef, Reader,
};
use oca_core::{
    ClassDef, EVENT_PROPERTY_CHANGED, METHOD_GET_ACTION_OBJECTS_RECURSIVE, METHOD_GET_ROLE,
};
use oca_types::{ClassId, Handle, MethodId, ONo, OcaStatus, PropertyId};

const ROOT: ONo = ONo::new(100);
const SUBSCRIPTIONS: ONo = ONo::new(4);
const BATCH: usize = 128;
const LATENCY_REQUESTS: usize = 64;
const SAMPLE_OBJECTS: usize = 16;
const HELLO: &[u8] = &[0x3b, 0, 4, 0, 0, 0, 11, 4, 0, 1, 0, 60];

#[derive(Debug)]
struct Reply {
    status: OcaStatus,
    count: u8,
    data: Vec<u8>,
}

type Event = (ONo, PropertyId);
type Notifications = HashMap<Event, Vec<u8>>;
type Request<'a> = (ONo, MethodId, u8, &'a [u8]);

fn change(event: oca_codec::Ocp1Notification2<'_>) -> (Event, Vec<u8>) {
    assert_eq!(event.event, EVENT_PROPERTY_CHANGED);
    assert_eq!(event.data.last(), Some(&1), "expected CurrentChanged");
    let property = oca_device::property_of(event.event, event.data).unwrap();
    let value = event.data[4..event.data.len() - 1].to_vec();
    ((event.emitter, property), value)
}

struct Controller {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
    next_handle: u32,
    largest_in: usize,
    largest_out: usize,
}

impl Controller {
    fn connect(address: &str) -> std::io::Result<Self> {
        let writer = TcpStream::connect(address)?;
        writer.set_nodelay(true)?;
        writer.set_read_timeout(Some(Duration::from_secs(10)))?;
        let reader = BufReader::new(writer.try_clone()?);
        let mut controller = Self {
            writer,
            reader,
            next_handle: 1,
            largest_in: 0,
            largest_out: 0,
        };
        controller.writer.write_all(HELLO)?;
        let frame = controller.receive()?;
        assert_eq!(frame[7], 4);
        Ok(controller)
    }

    fn receive(&mut self) -> std::io::Result<Vec<u8>> {
        let mut header = [0; 7];
        self.reader.read_exact(&mut header)?;
        let size = u32::from_be_bytes(header[3..].try_into().unwrap()) as usize + 1;
        let mut pdu = vec![0; size];
        pdu[..7].copy_from_slice(&header);
        self.reader.read_exact(&mut pdu[7..])?;
        self.largest_out = self.largest_out.max(size);
        Ok(pdu)
    }

    fn batch<'a>(
        &mut self,
        requests: impl IntoIterator<Item = Request<'a>>,
    ) -> std::io::Result<(Vec<Reply>, Notifications)> {
        let start = self.next_handle;
        let commands: Vec<_> = requests
            .into_iter()
            .map(|(ono, method, count, data)| {
                let handle = self.next_handle;
                self.next_handle += 1;
                Ocp1Command::new(
                    true,
                    Handle::new(handle),
                    ono,
                    method,
                    Ocp1Parameters::new(count, data).unwrap(),
                )
            })
            .collect();
        if commands.is_empty() {
            return Ok((Vec::new(), HashMap::new()));
        }
        let bytes = PduRef::new(&commands).encode_to_vec().unwrap();
        self.largest_in = self.largest_in.max(bytes.len());
        self.writer.write_all(&bytes)?;
        let mut replies = Vec::with_capacity(commands.len());
        let mut events = HashMap::new();
        // Device::feed emits PropertyChanged before the corresponding Set response.
        // On this single Controller session, receiving all replies therefore also
        // places a fence after every event this batch should have produced.
        while replies.len() < commands.len() {
            let frame = self.receive()?;
            let pdu = Pdu::decode(&mut Reader::new(&frame)).unwrap();
            for message in pdu.messages() {
                match message.unwrap() {
                    Message::Response(response) => {
                        assert_eq!(response.handle.get(), start + replies.len() as u32);
                        replies.push(Reply {
                            status: response.status,
                            count: response.parameters.count(),
                            data: response.parameters.data().to_vec(),
                        });
                    }
                    Message::Notification2(event) => {
                        let (key, value) = change(event);
                        assert!(events.insert(key, value).is_none());
                    }
                    Message::KeepAlive(_) => {}
                    other => panic!("unexpected message {other:?}"),
                }
            }
        }
        Ok((replies, events))
    }

    fn next_change(&mut self) -> std::io::Result<(Event, Vec<u8>)> {
        loop {
            let frame = self.receive()?;
            let pdu = Pdu::decode(&mut Reader::new(&frame)).unwrap();
            let mut messages = pdu.messages();
            match messages.next().unwrap().unwrap() {
                Message::Notification2(event) => {
                    assert!(messages.next().is_none());
                    return Ok(change(event));
                }
                Message::KeepAlive(_) => {}
                other => panic!("unexpected message {other:?}"),
            }
        }
    }
}

fn class(id: ClassId) -> &'static ClassDef {
    ALL_CLASSES
        .iter()
        .copied()
        .find(|class| class.class_id == id)
        .unwrap()
}

fn discover(controller: &mut Controller) -> std::io::Result<Vec<(ONo, &'static ClassDef)>> {
    let (replies, events) =
        controller.batch([(ROOT, METHOD_GET_ACTION_OBJECTS_RECURSIVE, 0, &[][..])])?;
    assert!(events.is_empty());
    assert_eq!(replies[0].status, OcaStatus::Ok);
    let list = OcaListRef::<OcaBlockMember>::decode_exact(&replies[0].data).unwrap();
    let mut objects = vec![
        (ONo::new(1), class(ClassId::new(&[1, 3, 1]))),
        (SUBSCRIPTIONS, class(ClassId::new(&[1, 3, 4]))),
        (ROOT, class(ClassId::new(&[1, 1, 3]))),
    ];
    objects.extend(list.iter().map(|member| {
        let id = member.unwrap().member_object_identification;
        (ONo::new(id.o_no), class(id.class_identification.class_id))
    }));
    Ok(objects)
}

fn subscribe(controller: &mut Controller, objects: &[(ONo, &ClassDef)]) -> std::io::Result<()> {
    for chunk in objects.chunks(BATCH) {
        let payloads: Vec<_> = chunk
            .iter()
            .map(|(ono, _)| {
                let mut data = ono.get().to_be_bytes().to_vec();
                data.extend_from_slice(&[0, 1, 0, 1, 1, 0, 0]);
                data
            })
            .collect();
        let requests = payloads
            .iter()
            .map(|p| (SUBSCRIPTIONS, MethodId::new(3, 8), 3, p.as_slice()));
        let (replies, events) = controller.batch(requests)?;
        assert!(events.is_empty());
        for ((ono, _), reply) in chunk.iter().zip(replies) {
            assert_eq!(
                reply.status,
                OcaStatus::Ok,
                "AddSubscription2 for ONo {ono}"
            );
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Property {
    ono: ONo,
    id: PropertyId,
    name: &'static str,
    type_name: &'static str,
    get: MethodId,
    set: Option<MethodId>,
}

fn properties(objects: &[(ONo, &'static ClassDef)]) -> Vec<Property> {
    let mut properties = Vec::new();
    for &(ono, class) in objects {
        for class in std::iter::successors(Some(class), |class| class.parent) {
            for (index, prop) in class.properties.iter().enumerate() {
                if let Some(get) = prop.getter {
                    properties.push(Property {
                        ono,
                        id: PropertyId::new(class.def_level, (index + 1).try_into().unwrap()),
                        name: prop.name,
                        type_name: prop.type_name,
                        get,
                        set: prop.setter,
                    });
                }
            }
        }
    }
    properties
}

fn values(property: Property, reply: Reply) -> Vec<Vec<u8>> {
    let original = reply.data;
    if reply.count == 3 {
        let width = match property.type_name {
            "OcaFloat32" => 4,
            "OcaUint16" => 2,
            other => panic!("unexpected ranged property type {other}"),
        };
        assert_eq!(original.len(), 3 * width);
        return vec![
            original[width..2 * width].to_vec(),
            original[2 * width..].to_vec(),
            original[..width].to_vec(),
        ];
    }
    assert_eq!(reply.count, 1);
    let alternative = match property.type_name {
        "OcaBoolean" => vec![1 - original[0]],
        "OcaMuteState" => vec![3 - original[0]],
        "OcaFloat32" => 0.125_f32.to_be_bytes().to_vec(),
        "OcaString" => b"\0\x04Load".to_vec(),
        "OcaList<OcaString>" => b"\0\x02\0\x04Idle\0\x06Active".to_vec(),
        "OcaList<OcaBoolean>" => vec![0, 2, 1, 0],
        "OcaMap<OcaPortID,OcaPortClockMapEntry>" => original.clone(),
        other => panic!("unexpected settable property type {other}"),
    };
    vec![alternative, original]
}

fn unavailable(status: OcaStatus) -> bool {
    matches!(status, OcaStatus::NotImplemented | OcaStatus::BadMethod)
}

fn read_all(controller: &mut Controller, properties: &[Property]) -> std::io::Result<()> {
    let mut failures = HashMap::new();
    for chunk in properties.chunks(BATCH) {
        let (replies, events) =
            controller.batch(chunk.iter().map(|p| (p.ono, p.get, 0, &[][..])))?;
        assert!(events.is_empty());
        for (property, reply) in chunk.iter().zip(replies) {
            if reply.status != OcaStatus::Ok {
                *failures
                    .entry((property.name, property.get, reply.status))
                    .or_insert(0) += 1;
            }
        }
    }
    println!(
        "getters={} failures={}",
        properties.len(),
        failures.values().sum::<usize>()
    );
    for ((name, id, status), count) in failures {
        println!("{name} {id:?}: {status:?} × {count}");
    }
    Ok(())
}

fn exercise(
    controller: &mut Controller,
    properties: &[Property],
) -> std::io::Result<(usize, usize)> {
    let mut changes = Vec::new();
    let mut skipped = 0;
    for chunk in properties.chunks(BATCH) {
        let (replies, events) =
            controller.batch(chunk.iter().map(|p| (p.ono, p.get, 0, &[][..])))?;
        assert!(events.is_empty());
        for (&property, reply) in chunk.iter().zip(replies) {
            if unavailable(reply.status) {
                skipped += 1;
            } else {
                assert_eq!(reply.status, OcaStatus::Ok, "Get {}", property.name);
                changes.push((property, values(property, reply), true));
            }
        }
    }

    let mut notifications = 0;
    for round in 0..3 {
        for chunk in changes.chunks_mut(BATCH) {
            let selected: Vec<_> = chunk
                .iter_mut()
                .filter(|(_, values, active)| *active && round < values.len())
                .collect();
            let requests = selected
                .iter()
                .map(|(p, values, _)| (p.ono, p.set.unwrap(), 1, values[round].as_slice()));
            let (replies, mut events) = controller.batch(requests)?;
            let mut verify = Vec::new();
            for ((p, values, active), reply) in selected.into_iter().zip(replies) {
                if unavailable(reply.status) {
                    skipped += 1;
                    *active = false;
                    continue;
                }
                assert_eq!(reply.status, OcaStatus::Ok, "Set {} at {}", p.name, p.ono);
                let value = &values[round];
                assert_eq!(
                    events.remove(&(p.ono, p.id)).as_ref(),
                    Some(value),
                    "PropertyChanged for {} at {}",
                    p.name,
                    p.ono
                );
                verify.push((*p, value));
                notifications += 1;
            }
            assert!(events.is_empty());
            let (replies, events) =
                controller.batch(verify.iter().map(|(p, _)| (p.ono, p.get, 0, &[][..])))?;
            assert!(events.is_empty());
            for ((p, value), reply) in verify.into_iter().zip(replies) {
                assert_eq!(reply.status, OcaStatus::Ok);
                assert!(
                    reply.data.starts_with(value),
                    "readback for {} at {}",
                    p.name,
                    p.ono
                );
            }
        }
    }
    Ok((notifications, skipped))
}

fn read_cpu(path: impl AsRef<std::path::Path>) -> std::io::Result<u64> {
    let stats = fs::read_to_string(path)?;
    stats
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .map_err(std::io::Error::other)
}

fn device_cpu(pid: &str) -> std::io::Result<u64> {
    if matches!(env::var("OCA_LOAD_ALL_THREADS").as_deref(), Ok("1")) {
        // native_sim's application and network stack run on different pthreads.
        // Count all Device threads for the CI transport probe.
        fs::read_dir(format!("/proc/{pid}/task"))?
            .map(|task| read_cpu(task?.path().join("schedstat")))
            .sum()
    } else {
        read_cpu(format!("/proc/{pid}/schedstat"))
    }
}

fn latency(controller: &mut Controller, pid: &str) -> std::io::Result<()> {
    let request = (ROOT, METHOD_GET_ROLE, 0, &[][..]);
    let check = |(replies, events): (Vec<Reply>, Notifications)| {
        assert!(events.is_empty());
        for reply in replies {
            assert_eq!(reply.status, OcaStatus::Ok);
            assert_eq!(reply.count, 1);
        }
    };
    check(controller.batch([request])?);

    let cpu = device_cpu(pid)?;
    let mut samples = [0; LATENCY_REQUESTS];
    let serial = Instant::now();
    for sample in &mut samples {
        let start = Instant::now();
        check(controller.batch([request])?);
        *sample = start.elapsed().as_micros();
    }
    let serial_us = serial.elapsed().as_micros();
    samples.sort_unstable();
    let start = Instant::now();
    check(controller.batch([request; LATENCY_REQUESTS])?);
    let batch_us = start.elapsed().as_micros();
    let cpu = device_cpu(pid)?
        .checked_sub(cpu)
        .ok_or_else(|| std::io::Error::other("Device CPU counter regressed"))?;
    println!(
        "commands-per-phase={LATENCY_REQUESTS} serial-us={serial_us} rtt-min-us={} rtt-p50-us={} rtt-max-us={} batch-us={batch_us} device-cpu-ns-per-command={}",
        samples[0], samples[LATENCY_REQUESTS / 2], samples[LATENCY_REQUESTS - 1],
        cpu / (2 * LATENCY_REQUESTS) as u64,
    );
    Ok(())
}

fn two_controllers(
    address: &str,
    a: &mut Controller,
    objects: &[(ONo, &'static ClassDef)],
) -> std::io::Result<()> {
    assert!(objects.len() >= 64, "use a large-tree description");
    let mut b = Controller::connect(address)?;
    let start = Instant::now();
    subscribe(a, objects)?;
    subscribe(&mut b, &objects[..1])?;

    let gain = properties(objects)
        .into_iter()
        .find(|p| p.name == "Gain" && p.set.is_some())
        .unwrap();
    let mut parameters = gain.ono.get().to_be_bytes().to_vec();
    parameters.extend_from_slice(&gain.id.def_level.to_be_bytes());
    parameters.extend_from_slice(&gain.id.index.to_be_bytes());
    parameters.extend_from_slice(&[1, 0, 0]);
    // B only holds one subscription, so a rejection here proves A hit its own
    // quota while there is still room in the shared table.
    let (replies, events) = a.batch([(SUBSCRIPTIONS, MethodId::new(3, 10), 4, &parameters[..])])?;
    assert_eq!(replies[0].status, OcaStatus::BufferOverflow);
    assert!(events.is_empty());
    subscribe(&mut b, &objects[1..])?;

    let (mut replies, events) = a.batch([(gain.ono, gain.get, 0, &[][..])])?;
    assert!(events.is_empty());
    assert_eq!(replies[0].status, OcaStatus::Ok);
    let current = replies[0].data[..4].to_vec();
    let value = values(gain, replies.remove(0))
        .into_iter()
        .find(|value| *value != current)
        .unwrap();
    let (replies, mut events) = a.batch([(gain.ono, gain.set.unwrap(), 1, &value[..])])?;
    assert_eq!(replies[0].status, OcaStatus::Ok);
    let key = (gain.ono, gain.id);
    assert_eq!(events.remove(&key).as_ref(), Some(&value));
    assert!(events.is_empty());
    assert_eq!(b.next_change()?, (key, value));
    println!(
        "controllers=2 subscriptions-per-controller={} quota-status=BufferOverflow verified-notifications=2 wall-us={}",
        objects.len(), start.elapsed().as_micros(),
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [address, expected, pid, mode @ ..] = args.as_slice() else {
        return Err(
            "usage: property_load ADDRESS OBJECTS DEVICE_PID [read-all|latency|sample|two-controllers]".into(),
        );
    };
    let mode = match mode {
        [] => "full",
        [mode]
            if matches!(
                mode.as_str(),
                "read-all" | "latency" | "sample" | "two-controllers"
            ) =>
        {
            mode
        }
        _ => return Err("unknown property_load mode".into()),
    };
    let expected: usize = expected.parse()?;
    let mut controller = Controller::connect(address)?;
    if mode == "latency" {
        return Ok(latency(&mut controller, pid)?);
    }
    let mut objects = discover(&mut controller)?;
    if expected != 0 {
        assert_eq!(objects.len(), expected);
    }
    if mode == "two-controllers" {
        return Ok(two_controllers(address, &mut controller, &objects)?);
    }
    let count = objects.len();
    if mode == "sample" {
        objects.truncate(SAMPLE_OBJECTS);
    }
    let mut properties = properties(&objects);
    if mode == "read-all" {
        return Ok(read_all(&mut controller, &properties)?);
    }
    properties.retain(|p| p.set.is_some());
    let first_handle = controller.next_handle;
    let cpu = device_cpu(pid)?;
    let start = Instant::now();
    subscribe(&mut controller, &objects)?;
    let subscribe_us = start.elapsed().as_micros();
    let (events, skipped) = exercise(&mut controller, &properties)?;
    let elapsed = start.elapsed().as_micros();
    let requests = u64::from(controller.next_handle - first_handle);
    let cpu = device_cpu(pid)?
        .checked_sub(cpu)
        .ok_or("Device CPU counter regressed")?;
    println!(
        "objects={count} exercised={} wall-us={elapsed} subscribe-us={subscribe_us} requests={requests} events={events} unavailable-properties={skipped} device-cpu-ns-per-command={} largest-in={} largest-out={}",
        objects.len(), cpu / requests, controller.largest_in, controller.largest_out,
    );
    Ok(())
}
