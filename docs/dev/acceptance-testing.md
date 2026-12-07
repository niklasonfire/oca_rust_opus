# Acceptance testing against the AES70.js stack

This project is validated against two tools from the DeutscheSoft AES70.js
ecosystem, run locally against our Rust device (or any OCP.1 device) on TCP
port **65000** (the de-facto default OCP.1 port):

1. **AES70.js's device conformance suite** (`tests/device.js`) — an automated
   pass/fail-style test runner that connects as a controller and probes the
   device's object tree, locking, property-change events, and callback
   methods.
2. **aes70explorer** — a browser GUI for manually poking at a device's object
   tree, properties, and methods.

Both tools live in git clones under `.reference/`, which is gitignored.
Nothing under `.reference/` is checked in; the clones and their
`node_modules` are local-only, reproducible from the commands below.

## Directory layout

```
.reference/
  AES70.js/                 # optional input to the encoder-vector test tooling
  aes70js-testsuite/        # controller conformance suite
  aes70explorer/            # DeutscheSoft/aes70explorer GUI + submodules (AWML, aux-widgets)
```

Use the `aes70js-testsuite` clone for the conformance suite. Model
regeneration uses the separate [AES70 Annex A inputs](../spec/README.md).

## Prerequisites

- Node.js and npm. Verified working versions: **node v22.23.1**, **npm
  10.9.8** (already present on this machine at `~/.local/bin`; no `pacman`
  install was needed). Any reasonably recent Node 18+ should work — AES70.js
  is an ESM package using `node --test` and has zero runtime dependencies.

## One-time setup

```bash
# Conformance suite (separate clone from .reference/AES70.js)
git clone https://github.com/DeutscheSoft/AES70.js.git .reference/aes70js-testsuite
cd .reference/aes70js-testsuite && npm ci && cd -
# AES70.js has zero npm dependencies, so npm ci just verifies the lockfile.

# Explorer GUI
git clone https://github.com/DeutscheSoft/aes70explorer.git .reference/aes70explorer
cd .reference/aes70explorer
git submodule update --init          # pulls in htdocs/AWML and htdocs/aux-widgets
cd src/nodejs && npm ci && cd -
```

`npm ci` for the explorer's `src/nodejs` currently reports 2 high-severity
advisories in its (small, ~20-package) dependency tree. That's upstream's
lockfile, not ours; not addressed here since this is a local dev/test tool,
not shipped code.

## Running the conformance suite

```bash
scripts/run-conformance.sh                  # defaults to 127.0.0.1:65000
scripts/run-conformance.sh 127.0.0.1:65000  # explicit host:port
```

This is a thin wrapper around:

```bash
cd .reference/aes70js-testsuite
node tests/device.js tcp:127.0.0.1:65000
```

`tests/device.js` runs its whole suite **twice** per target: once over a
plain TCP connection, then again through an internal TCP-fragmenting proxy
(it spins up a local relay that splits every write into random-sized chunks
with a small delay) to catch parsers that assume messages arrive in single
packets. Both passes must be clean.

### Running it inside the pinned Zephyr container

`scripts/run-conformance-in-container.sh` runs this same script, unmodified, inside the
pinned Zephyr build container the embedded port depends on (`docker/zephyr-build/Dockerfile`,
ADR-0008). It proves the container environment — Rust with the `native_sim` target triple,
Node, and the AES70.js conformance clone — against the **host** build; it builds no Zephyr
application. See `docs/dev/zephyr-container.md` for the image pin and what it settles.

### Running it with a behaviour trace

```bash
scripts/run-golden-trace.sh --runs 2      # spawn, run the oracle twice, compare the traces
```

This spawns a device, waits for the port, calls `run-conformance.sh` above **unchanged**,
and records what the device said through a `CommandObserver` — so a change in behaviour
shows up as the first diverging *command* rather than the first failing *test*. It never
reads the oracle's raw exit code; see the exit-code convention at the end of this document.

Read `golden-trace.md` before relying on it: the trace format, the normalisation rules, and
the measured reason the "two runs are byte-identical" criterion is not met today all live
there.

### Running it against the embedded seam's host C program

```bash
scripts/run-ffi-conformance.sh            # nm, selftest, oracle, golden trace
```

This builds the `oca-ffi` `staticlib`, checks it links no allocator, compiles
`crates/oca-ffi/host/oca-host.c` against it, and runs `run-conformance.sh` above
**unchanged** against that C program — twice, once for the default five-entry-point library
and once for the build that also carries the diagnostic command hook the trace needs. It
then normalises the run's raw event log and compares it with the golden trace. No Zephyr is
involved. See `embedded-seam.md`.

### Running the Zephyr build's canned exchange on the simulator

```bash
scripts/run-zephyr-smoke.sh               # native_sim/native/64, inside the pinned container
scripts/run-zephyr-smoke.sh --board native_sim   # the 32-bit variant
```

The oracle is **not** involved here, on purpose. This builds the `oca-ffi` `staticlib`
through CMake, links it into a Zephyr application, runs it on `native_sim`, and checks that a
fixed input byte vector produces the PDUs in `tests/golden/canned-pdus.txt` — the same vector
the host build answers through `oca-host --canned`. It also proves the CMake dependency list
is real and that a deliberate Rust panic reaches Zephyr's fatal-error path. See
`zephyr-smoke.md`; answering the oracle over the simulator's TAP interface is the next one.

### Running the oracle against the Zephyr build, over Zephyr's own TCP/IP stack

```bash
scripts/run-zephyr-conformance.sh                 # native_sim/native/64, inside the pinned container
scripts/run-zephyr-conformance.sh --skip-plain    # only the traced image; halves the runtime
```

The whole point of the port. Inside the pinned container it builds two Zephyr images (the
shipping ABI and the traced build), brings up a TAP interface, runs the simulator **in real
time**, waits for the port and calls `run-conformance.sh` above **unchanged** with the
simulator's address — then normalises the run's console into a **raw event log** and compares
it with `tests/golden/conformance-trace.txt`. It tears the simulator and the interface down on
success and on failure.

The container needs `--user root --cap-add=NET_ADMIN --device=/dev/net/tun`; the script
supplies them. See `zephyr-conformance.md`.

### Reading the results

A successful wrapper run reports six passing cases for the direct
connection and six for the fragmented connection, with no failed or
missing cases. If the device is unavailable, the direct run typically
reports a connection refusal and the proxy run reports a closed
connection. Check that the Stack is listening on the configured address.
Use the wrapper to interpret the runner's verdicts and exit status.

## Running the Explorer GUI

```bash
scripts/run-explorer.sh                  # defaults to 127.0.0.1:65000
scripts/run-explorer.sh 127.0.0.1:65000  # explicit host:port
```

> **Pointing it at the Zephyr build instead of the host build.** Start the device with
> `scripts/run-zephyr-device.sh` and use the same `127.0.0.1:65000` — that script publishes the
> simulator's port to the host, so nothing else here changes. See
> `docs/dev/zephyr-explorer.md`.

Thin wrapper around:

```bash
cd .reference/aes70explorer/src/nodejs
node server.js --no-mdns tcp:127.0.0.1:65000
```

UI is served at **http://localhost:8080**. Ctrl-C stops the server (nothing
is left running in the background). On successful start you'll see:

```
Starting with options { port: 8080, htdocs: '.../htdocs', host: undefined,
  capabilities: { manual_devices: true, license: false, mdns: false } }
Using static destination: { protocol: 'tcp', port: 65000, host: '127.0.0.1',
  name: '127.0.0.1_65000', source: 'static' }
HTTP Server running on port 8080 and host '::'.
```

### Linux mDNS caveat

Explorer's built-in mDNS auto-discovery (`--mdns`, on by default) relies on
the `dnssd` npm package, which conflicts with `avahi-daemon` on Linux and
does not reliably discover devices. **Workaround:** always run with
`--no-mdns` and pass the device as a static destination argument
(`tcp:<host>:<port>`), as both `run-explorer.sh` and the command above do.
Static destinations show up in the device list immediately with
`source: 'static'` and don't depend on mDNS at all.

### Driving the Explorer's tunnel from the command line

The Explorer UI is a browser app, but the OCP.1 traffic it carries goes through a
WebSocket tunnel on the Node server, which `curl` and a small script can reach:

| Endpoint | What it gives you |
|---|---|
| `GET /_api/capabilities` | `{"manual_devices":…, "license":…, "mdns":…}` |
| `GET /_api/destinations` | the device list, static entries included |
| `GET /_api/token` | the tunnel token; **rotates every 20 s**, so fetch it per connection |
| `ws://…/_control/<key>?<token>` | a raw TCP tunnel to that destination |

⚠ `<key>` is **not** the `name` field `/_api/destinations` reports. `lib/backend.js` keys
its destination map by `source-protocol-host-port` (`htdocs/js/devices.js`'s
`makeDestinationKey`), so a static device at `127.0.0.1:65000` is
`static-tcp-127.0.0.1-65000`, while `name` says `127.0.0.1_65000`. Using `name` gets
`Unknown destination` from the server's upgrade handler.

From the browser, open the static destination and expand the root block to
exercise the tunnel and display the role tree. The
[recorded controller runs](conformance-status.md) describe the checks made
through this path.

## How to interpret conformance-suite failures

- **Exit code is not reliable on its own.** `tests/device.js` calls
  `process.exit(0)` whenever `run()` resolves — and `run()` resolves even
  when every individual test printed `failed`. It only calls `exit(1)` on an
  infrastructure-level throw (e.g. an unsupported connection scheme like
  `foo://...`, or an uncaught error escaping `run_tests`). **You must scan
  the output text**, not just `$?`, to know whether tests passed.
  `scripts/run-conformance.sh` compensates for this: it greps the output for
  a `<name>\tfailed` line and exits 2 if it finds one, so it's usable as a
  CI gate — but if you invoke `node tests/device.js` directly, don't trust
  its exit code.
- **A test can print check failures and still say "OK".** Inside each test,
  assertions go through `this.check(cond, fmt, ...)`, which on failure calls
  `this.fail(...)` — and `fail()` is just `console.log(...)`, it does not
  throw or mark the test failed. The `OK`/`failed` verdict on a test's
  summary line reflects **only whether an exception was thrown** during
  `prepare()`/`run()`/`cleanup()` (e.g. a connection error, a timeout, or an
  explicit `this.fatal(...)` call, which does throw). This means: **read the
  full text output for every run**, including runs that report all `OK` —
  individual "check failed"-style diagnostic lines can be buried in
  otherwise-passing test output and are easy to miss if you only look at the
  `OK`/`failed` column.
- **`ECONNREFUSED` / `CloseError: Connection has been closed.`** across all
  tests means the device isn't reachable at all — start it first, don't
  debug protocol behavior yet.
- **A single test failing with `RemoteError` carrying an `OcaStatus`** value
  (e.g. `Locked`, `NotImplemented`, `BadMethod`, `BadONo`) means the device
  responded but the wrong way for that scenario — check the specific
  assertion message printed above the `ERROR:` line to see which behavior
  was expected.
- **Per-test timing** (`OK (N ms)`) is printed but there is no configurable
  threshold in the suite itself; a suspiciously slow `OK` (multi-second) on
  a fast local device is a smell worth investigating even though it's not a
  "failure" the suite will flag.
- **No CLI flag exists to select individual tests.** The list of tests run
  is hardcoded in `tests/device.js`'s `get_runner()` (`CheckTree`,
  `CheckPath`, `CheckRoleMap`, `Locking`, `PropertyChanges`,
  `CheckCallbackMethod` — `KeepaliveTests` is present in the source but
  commented out of the active list). To run a subset, edit that array in
  your local clone (this is a throwaway/local clone under `.reference/`, so
  it's safe to hack on) or use each test class's `static focus()` method,
  which `TestRunner.add()` checks: if any added test class overrides
  `focus()` to return `true`, only the focused subset actually runs.

## What `tests/device.js` requires of a device ("MVP done" bar)

The suite discovers the device's object tree starting at the **Root block**
(`device.Root`, i.e. `GetDeviceTree()` walks `OcaBlock.GetMembers()`
recursively over any child whose `ClassID` starts with `OcaBlock`'s ClassID)
and then runs six checks. Concretely, a device must implement:

- **`OcaBlock.GetMembers`** on the Root block and on every nested block, so
  the whole object tree can be enumerated (`CheckTree`, `CheckPath`,
  `CheckRoleMap`, `Locking`, `PropertyChanges` all depend on this working
  first — if it doesn't, every downstream test fails).
- **`OcaRoot.GetRole`** on every object in the tree — must return a
  non-empty, sibling-unique role name (`CheckPath`), and must match the
  path returned by the device's role map (`CheckRoleMap`, via
  `device.get_role_map()` which itself just re-walks the same tree).
- **`OcaRoot.GetClassIdentification`** on every object — the returned
  `ClassID` must be a prefix-match-consistent superstring of the class the
  controller resolved locally from the `ClassIdentification` embedded in
  `OcaBlockMember`/`OcaObjectIdentification` (`CheckTree`). Unknown/custom
  `ClassID`s are tolerated (the controller falls back to the closest known
  base class via `find_best_class()`), but `GetClassIdentification` itself
  must work.
- **`OcaRoot.GetOwner`** on every object — checked against the parent block's
  `ObjectNumber`, but failure here is only logged (soft, via `this.fail`,
  not `this.fatal`), so it will not flip a test's `OK`/`failed` verdict —
  still worth implementing correctly since the message is easy to miss.
- **`ObjectNumber >= 4096`** for every object below the Root — reserved
  ONos (0–4095, used by standard managers) must not appear as ordinary
  application objects in the tree.
- **`OcaRoot.GetLockable`** on every object (or a clean `NotImplemented`
  `OcaStatus` — that's treated as "not lockable, skip"), plus, for lockable
  objects: **`OcaRoot.LockTotal`** and **`OcaRoot.Unlock`**, and correct
  multi-client semantics — a second, independent controller connection must
  get an `OcaStatus.Locked` error calling `GetRole` on the object while it's
  locked by the first connection, and must succeed again immediately after
  `Unlock` (`Locking` test — this is the only test that opens a second
  client connection).
- **Property get/set/change-event triad** for every property AES70.js's
  bundled class library knows how to introspect on the resolved class
  (`PropertyChanges` test, via `o.get_properties()` / `o.GetPropertySync()`):
  for each such property with both a getter and setter, the getter must
  return an `Arguments`-shaped value where item 0/1/2 are
  `(currentValue, minValue, maxValue)` (this is the standard OCA
  "value+range" getter pattern, e.g. `GetGain`-style methods); the value
  returned must match what the "sync" bulk-read reports; setting the
  property must both (a) cause a **`PropertyChanged` event with
  `OcaPropertyChangeType.CurrentChanged`** to be delivered to a subscriber,
  and (b) be reflected by a subsequent get. Values are round-tripped through
  min, then max, then the original value. This transitively requires the
  device to implement **`OcaSubscriptionManager.AddSubscription`** (the
  suite first probes the newer `AddSubscription2`/EV2 delivery mode and
  falls back automatically to classic `AddSubscription` if that returns a
  `RemoteError` — so classic `AddSubscription`/`RemoveSubscription` alone is
  sufficient) and matching event notification delivery over the OCP.1
  keepalive'd connection. Properties that raise `NotImplemented` or
  `BadMethod` are skipped, not failed — so this test only exercises
  properties the device claims to support.
- **`OcaRoot.GetMembers`** (on the Root block object specifically) callable
  in both promise style and legacy callback style with consistent results
  (`CheckCallbackMethod`) — this exercises the AES70.js client library's own
  dual calling convention more than the device, but it does mean
  `GetMembers` must be safe to call twice in quick succession with identical
  results.
- **Keepalive is implemented but not exercised by `device.js`.** The suite
  sets `device.set_keepalive_interval(1)` on every connection it opens (so
  your device should tolerate/respond-to keepalive traffic without
  breaking), but the `KeepaliveTests` module (`IdleTime`, `RemoteClose`,
  which actively check TX/RX idle timers and remote-initiated close on
  silence) is imported yet commented out of the active test list — it is
  not part of the current pass/fail signal.

**Not required for this suite:** it does not touch `OcaDeviceManager`,
`OcaSecurityManager`, or any other standard manager object directly (they
aren't children of the Root block, so `GetDeviceTree()` never walks into
them), does not test UDP or WebSocket transports unless you pass a `udp:` or
`ws://` target on the command line (we use `tcp:`), and **does not write
persistent/destructive state** beyond normal property sets used for the
round-trip check (min → max → original value) and lock/unlock cycles, which
it always restores.

## Exit-code convention (reference)

| Scenario | `node tests/device.js` exit code |
|---|---|
| All connections and tests ran (regardless of per-test pass/fail) | `0` |
| Unsupported connection scheme passed on the command line, or an uncaught error escaping the run loop | `1` |
| No target argument given | `1` (usage message) |

`scripts/run-conformance.sh` overrides this with its own exit code so it can
be used as a real CI gate:

| Scenario | `scripts/run-conformance.sh` exit code |
|---|---|
| `.reference/aes70js-testsuite` missing or incomplete | `1` |
| Suite ran, at least one test line contains `failed` | `2` |
| Suite ran, all tests report `OK` | `0` |

The three harnesses that wrap it propagate that `2` and add codes of their own:

| Scenario | `run-golden-trace.sh` | `run-ffi-conformance.sh` | `run-zephyr-conformance.sh` |
|---|---|---|---|
| Everything passed | `0` | `0` | `0` |
| Setup failed | `1` | `1` | `1` |
| The oracle reported a failed test | `2` | `2` | `2` |
| The traces are not equivalent | `3` | `3` | `3` |
| The library links an allocator, or the C selftest or canned exchange failed | — | `4` | `4` |
| The buffer margin is gone (issue #13: largest `PduSize` above `SESSION_PDU_BUDGET`) | — | — | `5` |
| The stack high-water mark could not be measured (issue #13) | — | — | `6` |

`run-zephyr-smoke.sh` does not run the oracle at all, so its codes stand on their own:

| Scenario | `run-zephyr-smoke.sh` |
|---|---|
| Everything passed | `0` |
| Setup failed (no docker, no Zephyr tree, no binary produced) | `1` |
| The PDUs do not match `tests/golden/canned-pdus.txt` | `2` |
| The CMake dependency list is not real — a stale library can be linked | `3` |
| A deliberate panic did not reach Zephyr's fatal-error path | `4` |
