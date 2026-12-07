#![forbid(unsafe_code)]
//! `oca-factory` — spawn an AES70 device from a YAML description.
//!
//! ```text
//! oca-factory spawn examples/realistic.yaml            # build it and serve it
//! oca-factory spawn examples/realistic.yaml --port 0   # let the OS pick the port
//! oca-factory validate examples/realistic.yaml         # check it; never opens a socket
//! ```
//!
//! Both subcommands build the *same* object tree — `validate` just walks it and exits
//! instead of handing it to a listener, so what it prints is what `spawn` would serve, not
//! a second rendering of the YAML that could drift from it.
//!
//! # Threading
//!
//! `Server::serve` takes over the thread it is called on and borrows the device from that
//! frame, so the device is built on the main thread and Ctrl-C is handled by
//! `ServerHandle::shutdown` from the signal thread — the handle is `Send + Sync`, the
//! device is neither, and that asymmetry is the whole reason the split exists.

use std::collections::HashMap;
use std::io::{self, IsTerminal, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use clap::{Arg, ArgAction, ArgMatches, Command};

use oca_device::oca_classes::{OCA_BLOCK, OCA_DEVICE_MANAGER, OCA_SUBSCRIPTION_MANAGER};
use oca_device::oca_core::{ClassDef, Node, Outcome, SessionId, Topology};
use oca_device::oca_types::{MethodId, ONo, OcaStatus};
use oca_device::{CloseReason, CommandObserver, Device, SessionStats};
use oca_net::server::DEFAULT_PORT;
use oca_net::{Advertisement, Server, ServerConfig, ServerObserver};

use oca_factory::{
    command_count, first_mismatch, replay_raw, with_observed_device, DeviceSpec, ObjectClass,
    ObjectSpec, TraceRecorder,
};

fn main() -> ExitCode {
    let matches = cli().get_matches();
    let result = match matches.subcommand() {
        Some(("spawn", args)) => spawn(args),
        Some(("validate", args)) => validate(args),
        Some(("trace-diff", args)) => trace_diff(args),
        Some(("trace-replay", args)) => trace_replay(args),
        // `arg_required_else_help` and `subcommand_required` make this unreachable; clap
        // has already printed usage and exited.
        _ => Ok(()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _unused = writeln!(io::stderr(), "oca-factory: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The whole command-line surface.
fn cli() -> Command {
    let file = Arg::new("file")
        .value_name("FILE")
        .value_parser(clap::value_parser!(PathBuf))
        .required(true)
        .help("The YAML device description (see docs/device-yaml.md)");

    Command::new("oca-factory")
        .about("Spawn an AES70 (OCA) device from a YAML description")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("spawn")
                .about("Build the device and serve it over OCP.1 until Ctrl-C")
                .arg(file.clone())
                .arg(
                    Arg::new("port")
                        .long("port")
                        .value_name("PORT")
                        .value_parser(clap::value_parser!(u16))
                        .help("TCP port to listen on, overriding network.port. 0 asks the OS"),
                )
                .arg(
                    Arg::new("bind")
                        .long("bind")
                        .value_name("ADDR")
                        .value_parser(clap::value_parser!(IpAddr))
                        .help("Address to bind, overriding network.bind_address"),
                )
                .arg(
                    Arg::new("no-mdns")
                        .long("no-mdns")
                        .action(ArgAction::SetTrue)
                        .help("Do not advertise over mDNS, whatever network.mdns says"),
                )
                .arg(
                    Arg::new("mdns-name")
                        .long("mdns-name")
                        .value_name("NAME")
                        .conflicts_with("no-mdns")
                        .help("mDNS instance name, overriding network.mdns_name"),
                )
                .arg(
                    Arg::new("verbose")
                        .long("verbose")
                        .short('v')
                        .action(ArgAction::SetTrue)
                        .help("Log every command a controller sends, and its status"),
                )
                .arg(
                    Arg::new("trace")
                        .long("trace")
                        .value_name("FILE")
                        .value_parser(clap::value_parser!(PathBuf))
                        .help(
                            "Record a normalised behaviour trace and write it here on \
                             shutdown (see docs/dev/golden-trace.md)",
                        ),
                ),
        )
        .subcommand(
            Command::new("validate")
                .about("Parse the description, build the tree, print it, and exit")
                .arg(file),
        )
        .subcommand(
            Command::new("trace-diff")
                .about("Compare two traces and report the first differently answered command")
                .arg(
                    Arg::new("expected")
                        .value_name("EXPECTED")
                        .value_parser(clap::value_parser!(PathBuf))
                        .required(true)
                        .help("The reference trace, usually tests/golden/conformance-trace.txt"),
                )
                .arg(
                    Arg::new("actual")
                        .value_name("ACTUAL")
                        .value_parser(clap::value_parser!(PathBuf))
                        .required(true)
                        .help("The trace to check"),
                ),
        )
        .subcommand(
            Command::new("trace-replay")
                .about("Normalise a raw event log from an out-of-process device into a trace")
                .arg(
                    Arg::new("raw")
                        .value_name("RAW")
                        .value_parser(clap::value_parser!(PathBuf))
                        .required(true)
                        .help("The raw event log: `cmd` and `pdu` lines in emission order"),
                )
                .arg(
                    Arg::new("out")
                        .value_name("OUT")
                        .value_parser(clap::value_parser!(PathBuf))
                        .required(true)
                        .help("Where to write the normalised trace"),
                ),
        )
}

/// `oca-factory trace-replay RAW OUT`.
///
/// A device behind a C ABI — or, later, behind a serial console — cannot hold a
/// `TraceRecorder`, so it logs the two event streams it has and this normalises them here.
/// One normaliser, two builds; see `oca_factory::trace::replay_raw`.
fn trace_replay(args: &ArgMatches) -> Result<(), Box<dyn std::error::Error>> {
    let raw_path: &PathBuf = args.get_one("raw").expect("raw is required");
    let out_path: &PathBuf = args.get_one("out").expect("out is required");

    let trace = replay_raw(&std::fs::read_to_string(raw_path)?)?;
    std::fs::write(out_path, &trace)?;
    println!(
        "{}: {} commands, {} lines",
        out_path.display(),
        command_count(&trace),
        trace.lines().count()
    );
    Ok(())
}

/// `oca-factory trace-diff EXPECTED ACTUAL`.
///
/// The whole point of the exercise: the oracle can say a *test* failed, and this says which
/// *command* was answered differently. Equivalence is the multiset rule decided on issue #6
/// and documented in `oca_factory::trace`.
fn trace_diff(args: &ArgMatches) -> Result<(), Box<dyn std::error::Error>> {
    let expected_path: &PathBuf = args.get_one("expected").expect("expected is required");
    let actual_path: &PathBuf = args.get_one("actual").expect("actual is required");
    let expected = std::fs::read_to_string(expected_path)?;
    let actual = std::fs::read_to_string(actual_path)?;

    match first_mismatch(&expected, &actual) {
        None => {
            println!(
                "traces are equivalent: {} commands, {} lines",
                command_count(&expected),
                expected.lines().count()
            );
            Ok(())
        }
        Some(mismatch) => Err(format!(
            "{} does not answer like {}\n{mismatch}",
            actual_path.display(),
            expected_path.display()
        )
        .into()),
    }
}

/// `oca-factory validate FILE`.
fn validate(args: &ArgMatches) -> Result<(), Box<dyn std::error::Error>> {
    let path: &PathBuf = args.get_one("file").expect("file is required");
    let spec = DeviceSpec::from_path(path)?;

    let mut out = io::stdout().lock();
    writeln!(out, "{}: valid", path.display())?;
    // Building the tree is the real check: the YAML rules and the runtime's structural
    // rules are separate gates, and only the second one knows about duplicate object
    // numbers across managers or a role a class cannot store.
    with_observed_device(&spec, None, |device| -> io::Result<()> {
        writeln!(out)?;
        print_identity(&mut out, &spec)?;
        print_tree(&mut out, device)
    })??;
    Ok(())
}

/// `oca-factory spawn FILE`.
fn spawn(args: &ArgMatches) -> Result<(), Box<dyn std::error::Error>> {
    let path: &PathBuf = args.get_one("file").expect("file is required");
    let spec = DeviceSpec::from_path(path)?;

    // CLI beats YAML, on every field it names.
    let port = args
        .get_one::<u16>("port")
        .copied()
        .unwrap_or(spec.network.port);
    let bind: IpAddr = match args.get_one::<IpAddr>("bind") {
        Some(address) => *address,
        None => match &spec.network.bind_address {
            Some(text) => text.parse()?,
            None => IpAddr::from([0, 0, 0, 0]),
        },
    };
    let advertise = spec.network.advertise_mdns && !args.get_flag("no-mdns");
    let instance = args
        .get_one::<String>("mdns-name")
        .cloned()
        .unwrap_or_else(|| spec.network.mdns_name.clone());
    let verbose = args.get_flag("verbose");
    let trace_path: Option<&PathBuf> = args.get_one("trace");

    let log = Arc::new(Log::new(
        verbose,
        io::stderr().is_terminal(),
        class_map(&spec),
        trace_path.is_some(),
    ));
    let mut config = ServerConfig::new(SocketAddr::new(bind, port));
    config.observer = Some(Arc::clone(&log) as Arc<dyn ServerObserver>);
    if advertise {
        config.advertise = Some(Advertisement::new(instance.clone()));
    }

    // Everything that can fail before a device exists happens here, so the banner can name
    // the port that was really bound even when the config asked for 0.
    let server = Server::bind(config)?;
    let handle = server.handle();
    let local = server.local_addr();

    {
        let mut out = io::stdout().lock();
        print_identity(&mut out, &spec)?;
        writeln!(out, "listening on {local} (OCP.1 over TCP)")?;
        match server.advertisement() {
            Some(_) => writeln!(
                out,
                "advertising {instance:?} as _oca._tcp, protovers=4, port {}",
                local.port()
            )?,
            None => writeln!(out, "not advertising (mDNS disabled)")?,
        }
        if local.port() != DEFAULT_PORT {
            writeln!(
                out,
                "note: controllers try port {DEFAULT_PORT} by convention; point yours at \
                 tcp:{local}"
            )?;
        }
    }

    let shutdown = handle.clone();
    // A second Ctrl-C is left to the default handler, so a wedged shutdown is still
    // killable without `kill -9`.
    ctrlc::set_handler(move || {
        let _unused = writeln!(io::stderr(), "\noca-factory: shutting down");
        shutdown.shutdown();
    })?;

    let stats = with_observed_device(&spec, Some(log.as_ref()), |device| {
        {
            let mut out = io::stdout().lock();
            let _unused = print_tree(&mut out, device);
            let _unused = writeln!(out, "\nready — Ctrl-C to stop");
            let _unused = out.flush();
        }
        server.serve(device)
    })??;

    // After `serve` returns, so the trace covers the whole run and a crashed device leaves
    // no half-written file to be mistaken for a complete one.
    if let Some(path) = trace_path {
        let trace = log.trace().expect("the recorder was created for this path");
        trace.write_to(path)?;
        println!(
            "wrote {} trace line(s) to {}",
            trace.render().lines().count(),
            path.display()
        );
    }

    println!(
        "served {} connection(s): {} PDUs out, {} bytes in, {} bytes out, {} refused, \
         {} timed out, {} framing errors",
        stats.accepted,
        stats.pdus_out,
        stats.bytes_in,
        stats.bytes_out,
        stats.rejected,
        stats.peer_timeouts,
        stats.framing_errors
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Printing
// ---------------------------------------------------------------------------------------

/// The `device:` block, as one line, skipping whatever was left blank.
fn print_identity(out: &mut impl Write, spec: &DeviceSpec) -> io::Result<()> {
    let identity = &spec.identity;
    let name = if identity.name.is_empty() {
        "(unnamed device)"
    } else {
        &identity.name
    };
    let mut details: Vec<String> = Vec::new();
    if !identity.manufacturer.is_empty() {
        details.push(identity.manufacturer.clone());
    }
    if !identity.model.is_empty() {
        details.push(identity.model.clone());
    }
    if !identity.version.is_empty() {
        details.push(format!("rev {}", identity.version));
    }
    if !identity.serial_number.is_empty() {
        details.push(format!("s/n {}", identity.serial_number));
    }
    if details.is_empty() {
        writeln!(out, "{name}")
    } else {
        writeln!(out, "{name} — {}", details.join(", "))
    }
}

/// The resolved object tree: every object's ONo, class and Role, nesting shown by indent.
///
/// Read out of the live [`Device`] rather than off the spec, so it reports what a
/// controller would actually enumerate — managers included, which the YAML never mentions.
fn print_tree(out: &mut impl Write, device: &Device<'_>) -> io::Result<()> {
    let topology = device.tree().topology();
    let width = device
        .tree()
        .iter()
        .map(|object| object.class().name.len())
        .max()
        .unwrap_or(0);

    writeln!(out, "{} objects:", device.tree().len())?;
    for object in device.tree().iter() {
        if object.owner() == ONo::NONE && object.object_number() != ONo::new(100) {
            let class = object.class().name;
            writeln!(
                out,
                "  {:>6}  {class:width$}  {}",
                object.object_number().get(),
                object.role().as_str()
            )?;
        }
    }
    if let Some(root) = topology.root_block() {
        writeln!(
            out,
            "  {:>6}  {:width$}  (root block)",
            root.object_number().get(),
            root.class().name
        )?;
        print_members(out, &topology, root.object_number(), 1, width)?;
    }
    Ok(())
}

/// One block's members, and theirs, indented by depth.
fn print_members(
    out: &mut impl Write,
    topology: &Topology<'_>,
    block: ONo,
    depth: usize,
    width: usize,
) -> io::Result<()> {
    let members: Vec<&Node> = topology.members(block).collect();
    for member in members {
        writeln!(
            out,
            "  {:>6}  {:width$}  {:indent$}{}",
            member.object_number().get(),
            member.class().name,
            "",
            member.role().as_str(),
            indent = depth * 2,
        )?;
        print_members(out, topology, member.object_number(), depth + 1, width)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Logging
// ---------------------------------------------------------------------------------------

/// The CLI's logger: connections always, individual commands under `--verbose`.
///
/// One type implements both hooks because they are two halves of one story — `oca-net`
/// knows which socket a session belongs to and `oca-device` knows what arrived on it, and
/// neither knows the other's half.
#[derive(Debug)]
struct Log {
    verbose: bool,
    /// Whether stderr is a terminal, which is the only thing this decides colour on.
    colour: bool,
    /// Every object's class, so a `MethodID` can be named. See [`method_name`].
    classes: HashMap<u32, &'static ClassDef>,
    /// Commands seen, so an operator can tell a device that is idle from one that is stuck.
    commands: AtomicU64,
    /// The behaviour trace, when `--trace` asked for one.
    ///
    /// It lives here rather than beside the logger because [`with_observed_device`] installs
    /// exactly one [`CommandObserver`], and `--trace` and `--verbose` are independent flags.
    trace: Option<TraceRecorder>,
}

impl Log {
    fn new(
        verbose: bool,
        colour: bool,
        classes: HashMap<u32, &'static ClassDef>,
        trace: bool,
    ) -> Log {
        Log {
            verbose,
            colour,
            classes,
            commands: AtomicU64::new(0),
            trace: trace.then(TraceRecorder::new),
        }
    }

    /// The trace being recorded, if any.
    fn trace(&self) -> Option<&TraceRecorder> {
        self.trace.as_ref()
    }

    fn line(&self, body: &str) {
        let mut err = io::stderr().lock();
        let _unused = if self.colour {
            writeln!(err, "\x1b[2m{body}\x1b[0m")
        } else {
            writeln!(err, "{body}")
        };
    }
}

impl ServerObserver for Log {
    fn connected(&self, connection: u64, peer: SocketAddr, session: SessionId) {
        self.line(&format!(
            "[conn {connection}] {peer} connected (session {})",
            session.get()
        ));
    }

    fn disconnected(
        &self,
        connection: u64,
        session: SessionId,
        reason: Option<CloseReason>,
        stats: SessionStats,
    ) {
        let why = match reason {
            None => "closed".to_owned(),
            Some(CloseReason::PeerTimeout) => "dropped: peer missed three heartbeats".to_owned(),
            Some(CloseReason::Framing(error)) => format!("dropped: {error}"),
        };
        self.line(&format!(
            "[conn {connection}] {why} (session {}; {} PDUs, {} commands, {} responses, \
             {} keep-alives in / {} out, {} malformed, largest PDU {} B)",
            session.get(),
            stats.pdus,
            stats.commands,
            stats.responses,
            stats.keepalives_rx,
            stats.keepalives_tx,
            stats.malformed,
            stats.largest_pdu,
        ));
    }

    fn refused(&self, peer: Option<SocketAddr>) {
        match peer {
            Some(peer) => self.line(&format!("refused {peer}: too many connections")),
            None => self.line("refused a connection: too many connections"),
        }
    }
}

impl CommandObserver for Log {
    fn dispatched(
        &self,
        session: SessionId,
        command: &oca_device::oca_codec::Ocp1Command<'_>,
        outcome: Outcome,
    ) {
        if let Some(trace) = &self.trace {
            trace.dispatched(session, command, outcome);
        }
        self.commands.fetch_add(1, Ordering::Relaxed);
        // A failed command is worth seeing even without `--verbose` — but two statuses are
        // *correct answers*, not failures, and logging them would bury the real ones:
        // `NotImplemented` is what AES70.js's deliberate probing of absent methods gets,
        // and `Locked` is a second controller being told, exactly as designed, that
        // somebody else holds the object.
        let is_normal = matches!(
            outcome.status,
            OcaStatus::NotImplemented | OcaStatus::Locked
        );
        if !self.verbose && (outcome.is_ok() || is_normal) {
            return;
        }
        self.line(&format!(
            "  session {} → ONo {} {} [{}.{}] = {:?}",
            session.get(),
            command.target.get(),
            method_name(
                self.classes.get(&command.target.get()).copied(),
                command.method
            ),
            command.method.def_level,
            command.method.index,
            outcome.status,
        ));
    }

    fn transmitted(&self, session: SessionId, pdu: &[u8]) {
        if let Some(trace) = &self.trace {
            trace.transmitted(session, pdu);
        }
    }
}

/// A method's AES70 name, resolved against the class of the object it was aimed at.
///
/// The target's class is not optional information: a `MethodID` is a `(DefLevel, Index)`
/// pair, and a definition level is a *depth* in the class tree, not a place in it — `4.2`
/// is `OcaSwitch.SetPosition` and `OcaDynamics.SetFunction` and
/// `OcaTemperatureSensor`'s nothing-at-all, all at once. Naming it from the level alone
/// produces confident nonsense, so an ONo the CLI does not recognise gets `?` instead.
fn method_name(class: Option<&'static ClassDef>, method: MethodId) -> String {
    match class.and_then(|class| class.find_method(method)) {
        Some(found) => found.name.to_owned(),
        None => "?".to_owned(),
    }
}

/// Every object number the device will have, mapped to its class.
///
/// Built from the spec rather than from the device because the observer has to exist
/// *before* the device does — it is installed for the device's whole life. The two agree by
/// construction: `build.rs` instantiates exactly these classes at exactly these numbers.
fn class_map(spec: &DeviceSpec) -> HashMap<u32, &'static ClassDef> {
    fn walk(members: &[ObjectSpec], out: &mut HashMap<u32, &'static ClassDef>) {
        for member in members {
            if let ObjectClass::Block(block) = &member.class {
                walk(&block.objects, out);
            }
            let class = member.class.class_def();
            out.insert(member.ono, class);
        }
    }

    let mut out: HashMap<u32, &'static ClassDef> = HashMap::new();
    out.insert(1, &OCA_DEVICE_MANAGER);
    out.insert(4, &OCA_SUBSCRIPTION_MANAGER);
    out.insert(100, &OCA_BLOCK);
    walk(&spec.objects, &mut out);
    out
}
