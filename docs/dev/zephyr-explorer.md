# Driving the Zephyr device by hand from AES70 Explorer

The gate (`scripts/run-zephyr-conformance.sh`) proves the Zephyr build answers the
unmodifiable oracle. It does that in a sealed container with no published port, which is
deliberate — nothing on the developer's machine is touched — and it also means you cannot
look at the device while it runs.

This page is the other path: the **same** application, in the **same** pinned container, left
running with its port published to the host, so AES70 Explorer can be pointed at it and the
tree clicked through by hand.

```bash
scripts/run-zephyr-device.sh              # terminal 1 — the device, in the foreground
scripts/run-explorer.sh 127.0.0.1:65000   # terminal 2 — the GUI, on http://localhost:8080
```

Ctrl-C in terminal 1 stops the simulator and removes the interface. Nothing is left running.

## What to type into Explorer

| | |
| --- | --- |
| **Host** | `127.0.0.1` |
| **Port** | `65000` |
| Protocol | TCP (OCP.1) |

`scripts/run-explorer.sh 127.0.0.1:65000` already passes exactly that, as a **static
destination** (`node server.js --no-mdns tcp:127.0.0.1:65000`), so the device is in the list
the moment the UI loads and nothing has to be typed at all. If you would rather add it in the
UI — Explorer's *manual device* dialogue, `capabilities.manual_devices` is on — those are the
two fields.

**There is no discovery, by design.** mDNS lives only in `oca-factory`
(`crates/oca-net/src/discovery/mod.rs`); the Zephyr build advertises nothing, and Explorer's
own mDNS is broken on Linux anyway (see `docs/dev/acceptance-testing.md`). A static
destination is the whole story.

If you started the device with `--bind 0.0.0.0` to reach it from another machine, type that
machine's LAN address instead of `127.0.0.1`; the script's banner prints what it published.

## What you should see

The application is built from `crates/oca-factory/examples/realistic.yaml`, compiled into the
image as the **generated tree** (ADR-0007). Eight action objects under the root block:

```
 4096  OcaBlock              Input Channel 1
 4097  OcaSwitch             Input Channel 1/Mute
 4098  OcaSwitch             Input Channel 1/Phantom Power
 4099  OcaDynamics           Input Channel 1/Compressor
 4100  OcaBlock              Input Channel 2
 4101  OcaSwitch             Input Channel 2/Mute
 4102  OcaTemperatureSensor  Room Temperature
 5000  OcaTemperatureSensor  Fixed Room Sensor
```

`Room Temperature` reads 21.5 with a range of −10…60, and either `Mute` switch is a
two-position control you can set and read back. The device name is `Rack Unit 3000`.

## How the port gets to the host

```
Explorer                host loopback            container                simulator
────────                ─────────────            ─────────                ─────────
tcp:127.0.0.1:65000 ──▶ 127.0.0.1:65000 ──▶ docker -p ──▶ socat ──▶ 192.0.2.1:65000
                                                          (zeth)     Zephyr's own stack
```

Two hops, because one is not enough:

* **`docker -p` cannot reach `192.0.2.1` on its own.** That address does not belong to Linux.
  It belongs to Zephyr's IP stack, inside the simulator process, and the only way in is across
  the TAP interface `zeth`, whose Linux end is `192.0.2.2`. Docker publishes a *container*
  port — a Linux socket — so something in the container has to be listening on one.
* **`socat` is that something.** A plain TCP relay, `TCP-LISTEN:65000,fork` to
  `TCP:192.0.2.1:65000`, with `nodelay` on both sides. It knows nothing about OCP.1: no
  framing, no buffering decisions, so the PDUs the **Device** writes are the bytes Explorer
  reads. `fork` gives each controller its own relay and therefore its own OCP.1 **session**,
  which is what the device's per-session locking expects. socat is already in the pinned
  image, so this costs no change to the image the gate builds.

The rejected alternative was DNAT inside the container (`iptables -t nat -A PREROUTING …
--to 192.0.2.1:65000`). It needs `iptables`, which the image does not ship, and a namespaced
`net.ipv4.ip_forward` the container cannot set without asking for more privilege than the gate
already does. A userspace relay is the simplest thing that genuinely works, and it was tested
by running the real oracle across it (below).

**TEST-NET-1 stays inside the container.** `192.0.2.0/24` never appears on the host, no route
to it is added, and nothing on the machine is reconfigured. The only thing that shows up on
the host is the published port, bound to `127.0.0.1` unless `--bind` says otherwise.

## The script

```
scripts/run-zephyr-device.sh [options]

  --port PORT     port the Device serves on inside the simulator (default 65000)
  --host-port N   port to publish on the host (default: same as --port)
  --bind ADDR     host address to publish on (default 127.0.0.1 — this machine only)
  --board BOARD   Zephyr board (default native_sim/native/64)
  --iface NAME    TAP interface inside the container (default zeth)
  --trace         build the traced image, which prints the raw event log to the console
  --fresh         discard the cached build volume and build from scratch
  --no-docker     run directly, for a shell already inside the container
```

It shares `scripts/lib/zephyr-build.sh` with the gate: the pinned image
(`oca-zephyr-build:v0.29.3`), where the Zephyr tree is, and how the application is built,
including the allocator check on the archive CMake actually linked. What it does **not** share
is the `docker run` line — the gate publishes no port and this script does, and that one line
is the whole difference between them, so each spells its own out.

Container flags are the three ADR-0008 records — `--user root`, `--cap-add=NET_ADMIN`,
`--device=/dev/net/tun` — plus `-p`.

### Teardown

One `trap … EXIT`, reached from three directions and doing the same thing each time: stop the
relay, `SIGTERM` the simulator (never `SIGKILL` — native_sim turns `SIGTERM` into a graceful
`nsi_exit()` that flushes the console, which under `--trace` is the **raw event log**), then
`ip link del zeth`.

* **Ctrl-C** → the `INT` trap exits, the `EXIT` trap runs.
* **The simulator or the relay dying on its own** → the wait loop notices, says which, and
  exits non-zero through the same trap.
* **Anything else** → `--rm` and the container's own network namespace. Even if the script
  never gets to run, the interface goes when the container does.

Verified in all three directions: Ctrl-C, a `SIGKILL`ed simulator, and the container exit. In
each case `docker ps` came back empty, no `zephyr.exe` or `socat` was left behind, and
`127.0.0.1:65000` refused connections again.

### The build cache

The build lives in a named docker volume, `oca-zephyr-device`, not in the repo — this runs as
root, and a root-owned `target/` is a nasty parting gift. Keeping it is what makes the script
usable interactively: a cold build is a few minutes of cargo and CMake, a warm start
**16 seconds**, measured. `--fresh` empties the volume; `docker volume rm oca-zephyr-device` removes it.

## The evidence that the bridge carries a real connection

Not a GUI session — this was checked headlessly, twice, against a device started exactly as
above.

**1. The unmodifiable oracle, run from the host across the bridge.** This is the same script
the gate uses, pointed at the published port instead of at the TAP address:

```sh
scripts/run-conformance.sh 127.0.0.1:65000
```

The run passed all six checks in both transport modes. It exercised
fourteen sessions, including two concurrent sessions for locking.
Notifications and fragmented commands passed through the published
Docker port and socat relay into the Zephyr stack. The largest PDU was
2,060 bytes, matching the run that connects to the TAP address directly.

Note that this is *not* a second gate. ADR-0008 keeps the oracle inside the container on
purpose, so that a test whose subject is a network boundary does not acquire a second one.
Running it from the host is a check on **this bridge**, and the golden trace is not compared.

**2. AES70 Explorer's own server, driven headlessly.** `scripts/run-explorer.sh
127.0.0.1:65000` was started, and its WebSocket tunnel driven with AES70.js's `RemoteDevice` —
the library the UI runs on, over the same tunnel the UI uses, so what it enumerates is what the
UI shows (the recipe is in `docs/dev/acceptance-testing.md`):

```
device name  : Rack Unit 3000
role map     : 8 objects, ONos 4096-4102 and 5000     (the table above)
Mute Position: value 0, min 1, max 2
SetPosition(2) -> read back 2
SetPosition(0) -> read back 0
Room Temperature Reading: [ 21.5, -10, 60 ]
```

Tree enumerated, a property read, a property set and read back — issue #15's third acceptance
criterion, minus the mouse.

> One thing that fell out of poking at it: `OcaSwitch.SetPosition` accepts a position outside
> the min/max its own getter reports (`SetPosition(9)` was accepted against min 1, max 2). The
> oracle never sees this because it only ever sets the reported min and the reported max. That
> is a device-stack finding, not a bridge finding, and it is not fixed here.

## What this path does not prove

It is not a gate and must not become one. The golden trace is not compared, the memory gates
are not read, and the oracle is not run inside the container. `scripts/run-zephyr-conformance.sh`
remains the only pass criterion, unchanged and still publishing no port; this script only makes
the same build reachable while a human looks at it.
