# What a real AES70 controller expects from our device

Target: **AES70 Explorer** (DeutscheSoft) must discover our Rust device, enumerate its
object tree, read/write properties, and receive notifications.

These notes record the observed behavior of the Explorer and AES70.js 2.0.19
against a project-authored mock device. The protocol model follows the
[AES70-2 and AES70-3 annexes](README.md). See the
[conformance results](../dev/conformance-status.md) for what the Stack
verifies today. [AES70 Explorer](https://github.com/DeutscheSoft/aes70explorer),
[AES70.js](https://github.com/DeutscheSoft/AES70.js),
[AWML](https://github.com/DeutscheSoft/AWML).

---

## Minimum viable device — the short version

To make the Explorer light up, we need exactly this and nothing more:

1. A TCP listener (default **65000**) speaking OCP.1, big-endian, sync byte `0x3B`,
   `messageSize = total_bytes − 1`.
2. **Send a KeepAlive PDU on connect and every ~750 ms thereafter.** Non-negotiable — the
   Explorer issues zero commands until it sees one, and disconnects after 3 s of silence.
3. **ONo 100** = an `OcaBlock` (ClassID `1.1.3`) answering `GetActionObjects` (method `3.5`)
   with an `OcaList<OcaObjectIdentification>` carrying each member's correct ClassID.
4. **ONo 4** = `OcaSubscriptionManager` answering `AddSubscription2` (method `3.8`) /
   `RemoveSubscription2` (`3.9`).
5. **ONo 1** = `OcaDeviceManager`. Every other manager ONo in 2..13 must answer
   `BadONo` (5) if absent.
6. Every object: `GetClassIdentification` (`1.1`), `GetRole` (`1.5`, non-empty & unique),
   `GetOwner` (`2.10`). User objects at ONo ≥ 4096.
7. `Notification2` PDUs (type 5) for `PropertyChanged` (event `1.1`) on subscribed objects.
8. Every unimplemented method returns `NotImplemented` (8) or `BadMethod` (11) — never
   silence, never another status.

Then: `node server.js --no-mdns tcp:127.0.0.1:65000` and open <http://localhost:8080>.
Tighter loop: `node tests/device.js tcp:127.0.0.1:65000` from an AES70.js checkout (§6).

---

## 0. Architecture: who talks to whom

```
┌──────────────────────┐   HTTP :8080    ┌──────────────────────┐   raw TCP    ┌───────────┐
│ Explorer UI (browser │◄───────────────►│ Explorer NodeJS      │◄────────────►│ OUR RUST  │
│ or Electron shell)   │   WebSocket     │ backend (server.js)  │   OCP.1      │ DEVICE    │
│  AES70.js + AWML     │◄───────────────►│  WS⇄TCP tunnel       │              │           │
└──────────────────────┘  /_control/<k>  │  + mDNS browser      │              └───────────┘
                                          └──────────────────────┘
```

**The single most important consequence: our device speaks plain TCP OCP.1 and nothing
else.** It does *not* need a WebSocket server, TLS, or HTTP. The Explorer's own NodeJS
process terminates the WebSocket and opens an ordinary TCP socket to us.

The tunnel forwards bytes over TCP. The Stack uses the OCP.1 header to recover
message boundaries from that stream. [Explorer TCP tunnel](https://github.com/DeutscheSoft/aes70explorer/blob/master/src/nodejs/lib/websocket_tcp_tunnel.js).

[VERIFIED end-to-end on this machine] Started `node server.js --port 8099 --no-mdns
127.0.0.1:65000`, opened `ws://localhost:8099/_control/static-tcp-127.0.0.1-65000?<token>`,
sent one KeepAlive PDU, and received the mock device's KeepAlive back through the tunnel
byte-for-byte.

---

## 1. What AES70 Explorer requires from our device — ordered checklist

This is derived from `AWML/src/backends/aes70.js`, which is the class the Explorer
registers as its backend (`aes70explorer/htdocs/js/remote_backends.js:3,124,170`).

### Step 1 — Answer the initial heartbeat

The Explorer starts the TCP session by sending a KeepAlive with a one-second
interval. It waits for the device's heartbeat before enumerating objects. Send
a KeepAlive with a positive interval to let enumeration proceed. The standalone
`printDevice` command starts querying immediately on its TCP connection.
[AWML backend](https://github.com/DeutscheSoft/AWML),
[Stack controller sequence](../../crates/oca-device/tests/controller_sequence.rs).

### Step 2 — Keep sending KeepAlives, or get disconnected.

With the Explorer's one-second interval, three seconds without traffic closes
the connection. An idle Stack device sends a heartbeat every 750 ms at that
interval. The Stack also closes sessions after three intervals without traffic
from their controller. [Controller conformance test](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/tests/device/keepalive.js),
[Stack session tests](../../crates/oca-device/tests/sessions.rs).

### Step 3 — Answer `GetActionObjects` on the root block, ONo 100.

The controller starts at the root `OcaBlock` at object number 100. The
Explorer can subscribe to changes to that block before fetching its members.
`GetActionObjects` (`3.5`, historically called `GetMembers`) takes no
arguments and returns one list. Each list item carries the member's ONo,
ClassID and class version. The controller uses those class identifiers
directly when constructing the initial tree.
[AES70-2 OcaBlock reference](https://docs.deuso.de/AES70-OCC/Control%20Classes/OcaBlock.html),
[Stack controller sequence](../../crates/oca-device/tests/controller_sequence.rs).

### Step 4 — Have a resolvable ClassID on every object.

When an exact ClassID is unknown, the controller falls back to the closest
recognized ancestor. Give vendor subclasses an appropriate standard-class
prefix, with level `1` at the root. The controller needs a recognized class
to allocate its local representation.
[AES70.js controller class resolution](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/src/controller/remote_device.js#L353-L362).

Reference ClassIDs (from the generated classes):

| Class | ClassID | ClassVersion (2024) |
|---|---|---|
| `OcaRoot` | `1` | 3 |
| `OcaWorker` | `1.1` | 3 |
| `OcaBlock` | `1.1.3` | 3 |
| `OcaMatrix` | `1.1.5` | 4 |
| `OcaGain` | `1.1.1.5` | 3 |
| `OcaAgent` | `1.2` | 3 |
| `OcaManager` | `1.3` | 3 |
| `OcaDeviceManager` | `1.3.1` | 3 |
| `OcaSubscriptionManager` | `1.3.4` | 4 |

Recursion into children only happens when `ClassID.startsWith(OcaBlock.ClassID)`, i.e.
starts with `1.1.3` (`remote_device.js:434`).

### Step 5 — Answer `GetRole` (method `1.5`) on every object, with a unique non-empty string.

The Explorer uses `GetRole` to label each member and build its path. Return
one nonempty `OcaString` and keep roles unique within each block. That matches
the controller's tree checks.
[Controller tree test](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/tests/device/check_tree.js).

### Step 6 — Answer manager probes on ONos 1..13, or return `BadONo` (5).

The controller probes managers with `GetClassIdentification`. Return
`BadONo` (5) for an absent manager. That lets the controller continue the
walk. [Controller device enumeration](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/src/controller/fetch_device_content.js).

Manager ONos are protocol assignments:

| ONo | Manager | ONo | Manager |
|---|---|---|---|
| 1 | DeviceManager | 8 | LibraryManager |
| 2 | SecurityManager | 9 | AudioProcessingManager |
| 3 | FirmwareManager | 10 | DeviceTimeManager |
| 4 | **SubscriptionManager** | 11 | TaskManager |
| 5 | PowerManager | 12 | CodingManager |
| 6 | NetworkManager | 13 | DiagnosticManager |
| 7 | MediaClockManager | 14 | LockManager |

The observed controller walk probes managers 1 through 13. The Stack
instantiates `OcaDeviceManager` once at ONo 1 and
`OcaSubscriptionManager` at ONo 4 for event delivery.
[OcaDeviceManager reference](https://docs.deuso.de/AES70-OCC/Control%20Classes/OcaDeviceManager.html).

### Step 7 — Support event subscription via `OcaSubscriptionManager`, EV2 preferred.

The controller tries `AddSubscription2` (`3.8`) first. A remote error moves
that connection to the legacy `AddSubscription` (`3.1`) path. The Stack
supports both forms.
[Controller subscription handling](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/src/controller/remote_device.js#L223-L264).

`AddSubscription2` signature (`ControlClasses/OcaSubscriptionManager.js:66-72`), 3 params:

1. `OcaEvent` = `{ EmitterONo: u32, EventID: { DefLevel: u16, EventIndex: u16 } }`
2. `OcaNotificationDeliveryMode` — u8, `Normal = 1` (`types/OcaNotificationDeliveryMode.js`)
3. `OcaBlob` — u16 length + bytes; the controller always sends **length 0**

`RemoveSubscription2` is method `3.9` with the same signature.

Legacy `AddSubscription` (`3.1`) supplies the event, subscriber method,
subscriber context, delivery mode and destination. The device echoes the
subscriber data in legacy notifications.

### Step 8 — Emit `PropertyChanged` notifications.

The Explorer subscribes to the object's generic `PropertyChanged` event
(`1.1` on `OcaRoot`) and selects the property using the ID in the notification
payload. Its notification subscription uses normal delivery and an empty
destination blob. [Controller property event](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/src/controller/property_event.js),
[Stack notification codec](../../crates/oca-core/src/event.rs).

The value in `OcaPropertyChangedEventData` occupies the bytes between the
property ID and the final change-type byte:

```
[ PropertyID.DefLevel u16 ][ PropertyID.PropertyIndex u16 ][ value bytes ... ][ ChangeType u8 ]
                                                            ^ everything between
                                                              the ID and the last byte
```

The value has no length prefix. `OcaPropertyChangeType`:
`CurrentChanged = 1`, `MinChanged = 2`, `MaxChanged = 3`,
`ItemAdded = 4`, `ItemChanged = 5`, `ItemDeleted = 6`
(`AES70.js/src/types/OcaPropertyChangeType.js`).

Use PDU type **5 (`Notification2`)**, which is far simpler than type 2. [VERIFIED]
`client_connection.js:290` accepts either.

### Step 9 — Serve property getters, and tolerate being asked for everything.

When the Explorer opens an object it reads every property of every class in the object's
ancestry, by calling `Get<PropertyName>` (`AES70.js/src/controller/property.js:29-32,115`).
`fetchDeviceContent` does the same for the whole tree.

Return `NotImplemented` (8) for a declared stub. The controller also
understands `BadMethod` (11) as an unavailable getter. Other errors may
stop a property walk.
[Controller device enumeration](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/src/controller/fetch_device_content.js).

Bounded properties (gain, level, …) return **3 parameters**: value, min, max. AES70.js
wraps these as `Arguments` and the Explorer renders a slider with real limits
(`fetch_device_content.js:36-52`). A `paramCount` of 1 also works — you just lose the range.

### Step 10 — Object numbering.

Assign user objects an ONo of at least 4096. The controller suite checks the
range and calls `GetOwner` (`2.10` on `OcaWorker`) on each block member to find
its container. [Controller tree test](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/tests/device/check_tree.js).

### Step 11 — Handle batched messages and TCP fragmentation.

[VERIFIED empirically] The controller batches up to 64 KB of PDUs into a single OCP.1
message with `messageCount > 1` (`AES70.js/src/connection.js:34`,
`src/OCP1/message_generator.js`). In my capture the controller sent **one message
containing 21 commands**. Our parser must loop over `messageCount` PDUs per message, and
must handle several messages arriving in one `read()`.

Conversely a TCP segment may contain a *partial* message; AES70.js's own conformance runner
deliberately re-runs every test through a `FragmentationProxy` that splits writes at random
byte boundaries (`AES70.js/tests/device.js:36-95`). Our framing must buffer and resume.

KeepAlive PDUs are never batched with others, and a KeepAlive message must have
`messageCount == 1` — otherwise the controller throws `'Bad KeepAlive message count.'`
(`src/OCP1/decode_message.js:43-44`).

---

## 2. Controller command sequence

The sequence below summarizes the exchanges observed over TCP with the
project's mock device. The
[Stack regression test](../../crates/oca-device/tests/controller_sequence.rs)
exercises the same path.

### 2a. The Explorer / AWML path (`wait_for_keepalive` + role map + notifications)

| Controller action | Device response |
|---|---|
| Connect and send a KeepAlive | Return a KeepAlive so enumeration can proceed |
| Subscribe to the root and request its members, in one command batch | Acknowledge the subscription and return the member identifications |
| Read the role of the gain object | Return its role string |
| Subscribe to the gain object and call `GetGain` | Acknowledge the subscription and return the value and bounds |
| Call `SetGain` | Acknowledge the change and notify the subscriber with `CurrentChanged` |

For example, a device reporting a new gain of `−12.5` dB would encode
the `Notification2` property payload as `0004 0001 c1480000 01`:
property `4.1`, one big-endian float, and the change type. The original
mock exchange confirmed that the controller delivered the decoded value to
its notification handler.

### 2b. The `printDevice` / `fetchDeviceContent` path (full tree dump)

The CLI starts with `GetActionObjects` at ONo 100, probes managers 1 through
13, then batches property reads for the objects it found. A `BadONo` reply
to a manager identity probe omits that manager from the dump. In the
observed exchange, a DeviceManager batch carried 21 commands.
[Controller device enumeration](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/src/controller/fetch_device_content.js).

---

## 3. Transport and discovery facts

### Wire format (OCP.1 over TCP) — all big-endian [VERIFIED]

Every `DataView.setUintN(pos, v)` call in AES70.js omits the `littleEndian` argument, so
**everything is big-endian / network order**. Confirmed by my mock, which writes
`writeUInt32BE` throughout and was decoded correctly.

**Message header — 10 bytes** (`src/OCP1/encode_message.js:21-51`,
`src/OCP1/decode_message.js:17-54`):

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | Sync value, **`0x3B`** (`;`) |
| 1 | 2 | Protocol version — AES70.js writes **4** (= AES70-2024) |
| 3 | 4 | `messageSize` |
| 7 | 1 | `messageType` |
| 8 | 2 | `messageCount` |

**`messageSize` excludes the sync byte.** The field counts the nine remaining
header bytes and every PDU byte. A KeepAlive with a two-byte seconds field
therefore occupies 12 bytes on the wire and reports a message size of 11.
[Stack frame codec](../../crates/oca-codec/src/frame.rs).

Protocol version constants (`src/OCP1/protocol_version.js`): `2015 = 1`, `2018 = 2`,
`2023 = 3`, `2024 = 4`. AES70.js **ignores the received version entirely** — the decoder
skips those two bytes (`decode_message.js:23`). So we can echo 4 and not worry.

**Message types** (`decode_message.js:8-15`) — array index *is* the type number:

| Type | PDU | Encoded length |
|---|---|---|
| 0 | `Command` (no response) | `17 + params` |
| 1 | `CommandRrq` (response required) | `17 + params` |
| 2 | `Notification` (legacy) | `23 + context + params` |
| 3 | `Response` | `10 + params` |
| 4 | `KeepAlive` | 2 or 4 |
| 5 | `Notification2` | `13 + params` |

**Command / CommandRrq body** (`src/OCP1/command.js:22-53`):
`u32 length | u32 handle | u32 targetONo | u16 methodDefLevel | u16 methodIndex | u8 paramCount | params…`

**Response body** (`src/OCP1/response.js:20-71`):
`u32 length | u32 handle | u8 statusCode | u8 paramCount | params…`

**Notification2 body** (`src/OCP1/notification2.js:20-47`):
`u32 length | u32 emitterONo | u16 eventDefLevel | u16 eventIndex | u8 exceptionFlag | params…`

**KeepAlive body** (`src/OCP1/keepalive.js:16-44`): **2 bytes means seconds, 4 bytes means
milliseconds.** Encoder picks 2 bytes when the ms value is a whole number of seconds.
Decoder: `len == 4 → time = u32 (ms)`, `len == 2 → time = u16 * 1000`. There is no flag —
**the unit is inferred purely from the PDU length.**

### Discovery [VERIFIED for the Explorer's own behaviour]

Advertise `_oca._tcp.local` with the actual OCP.1 TCP port in the SRV record.
The Explorer's browsing path uses the service name, port and first IPv4
address. It accepts TCP destinations and can omit IPv6-only services. Publish
the standard TXT keys for other consumers. [Explorer discovery](https://github.com/DeutscheSoft/aes70explorer/blob/master/src/nodejs/lib/discovery.js),
[Stack discovery tests](../../crates/oca-net/tests/discovery_mdns.rs).

### DNS-SD service names are IANA-registered [VERIFIED]

The OCA Alliance registered the service names with IANA (registrant Stephan van Tienen,
2012-10-11 / 2017-05-19). Confirmed against
<https://www.iana.org/assignments/service-names-port-numbers/service-names-port-numbers.csv>:

| Service name | Transports | Purpose | Defined TXT keys |
|---|---|---|---|
| `oca` | TCP, UDP | Plain OCP.1 | `txtvers`, `protovers` |
| `ocasec` | TCP, UDP | Secure OCP.1 | `txtvers`, `protovers` |
| `ocaws` | TCP | Plain OCP.1 via WebSocket | `txtvers`, `protovers`, `path` |

Those five rows are the complete set of `oca*` registrations, so the DNS-SD types are
**`_oca._tcp`** (what we need), `_oca._udp`, `_ocasec._tcp`, `_ocasec._udp`, `_ocaws._tcp`.
There is no `_ocaws._udp` and no secure-WebSocket type.

The Stack's advertised services are defined in
[`service_type.rs`](../../crates/oca-net/src/discovery/service_type.rs).

### TXT records to publish

`txtvers` and `protovers` are protocol-required; everything else is application-specific.
`protovers` is the **decimal AES70 version from `OcaDeviceManager.GetOcaVersion`** — we
report **4** for AES70-2024.

An example for a plain TCP test device is `txtvers=1`, `protovers=4`
and `serialNumber=LAB-017`. `modelGUID` and `serialNumber` carry optional
identity information. The `path` key applies to the WebSocket service.
Use the device name for the DNS-SD instance.
[Stack TXT record implementation](../../crates/oca-net/src/discovery/txt.rs).

### Port: 65000 is convention, NOT an assignment [VERIFIED]

**IANA assigns no port number to `oca`, `ocasec`, or `ocaws`** — the Port Number column is
empty for all five rows, and nothing at all is registered on 65000. These are service-name
registrations only. **Controllers are expected to learn the port from the SRV record.**

The Stack defaults to 65000 for plain TCP. A second local test device can
listen on 64123, with 64123 in its SRV record. The Stack supports a
configurable port.
[Stack server configuration](../../crates/oca-net/src/server/mod.rs).

### WebSocket binding (`_ocaws._tcp`) — for later, not needed for the Explorer

Registered with IANA 2017-05-19. Path comes from the `path` TXT key, defaulting to `/`.
SwiftOCA builds `ws://<host>:<port>/`
([`ConnectionBroker.swift:222-223`](https://github.com/PADL/SwiftOCA/blob/2b592060ae56119661c73e0ae5589f8f954c319c/Sources/SwiftOCA/OCA/Browsing/ConnectionBroker.swift#L222-L223))
and serves it at root. PDUs travel in **binary** frames. **UNVERIFIED:** no implementation
found negotiates a WebSocket subprotocol name for OCP.1, and none is registered with IANA.
We do not need this for the Explorer — its NodeJS backend does the WS termination for us
(§0).

**Explorer HTTP/WS endpoints** (`aes70explorer/src/nodejs/lib/http.js`):
`GET /_api/capabilities`, `GET /_api/token`, `GET /_api/destinations`,
`PUT|DELETE /_api/destinations/<name>`, and the tunnel at
`ws://host:8080/_control/<source>-<protocol>-<host>-<port>?<token>`. The token rotates
every 20 s (`http.js:79-81`) and the upgrade is rejected without a matching one
(`http.js:246`).

---

## 4. Interop gotchas

1. **`messageSize` excludes the sync byte.** `9 + Σ pdu_len`, not `10 + …`. Most common
   framing bug. [VERIFIED, §3]

2. **KeepAlive unit is encoded in the length, not a flag.** 2 bytes = seconds,
   4 bytes = milliseconds. A device that always writes u32 seconds will be read as
   milliseconds and the controller will conclude we want a sub-millisecond keepalive.
   [VERIFIED `src/OCP1/keepalive.js:16-44`]

3. **The device must send KeepAlives first and continuously.** The Explorer will not issue
   *any* command until it has seen one, and drops the link after 3 s of total silence.
   [VERIFIED §1 steps 1-2]

4. **`OcaString` uses a codepoint count.** The prefix of a one-character
   string containing a four-byte UTF-8 character is `0001`.
   [Stack string codec](../../crates/oca-codec/src/string.rs).

5. **`ClassID` is `String16`, i.e. UTF-16BE**: `u16 count` followed by `count × u16`, one
   u16 per class-hierarchy level (`src/OCP1/String16.js`, `OcaClassIdentification.js`).
   `OcaBlock` = `0003 0001 0001 0003`. Do not encode it as a dotted ASCII string.

6. **`OcaPropertyChangedEventData` has no length prefix on the value.** Layout is
   `PropertyID(4B) | value… | ChangeType(u8)`, and the value is defined as "everything up
   to the last byte" (`RestWithOffset(1)`). A trailing pad byte will corrupt the decode.
   [VERIFIED §1 step 8]

7. **Legacy `Notification` (type 2) only encodes parameters when `param_count > 1`**
   (`src/OCP1/notification.js:66,83`) — because the event itself counts as parameter 1.
   Sidestep this entirely by using `Notification2` (type 5).

8. **Unimplemented manager ONos must return `BadONo` (5), not `NotImplemented` (8).**
   Status 5 is the *only* status treated as "manager absent"; anything else is rethrown and
   aborts the whole device fetch. [VERIFIED `fetch_device_content.js:101-112`]

9. **Unimplemented *methods* must return `NotImplemented` (8) or `BadMethod` (11)** — those
   two, and only those two, are swallowed by both `fetchDeviceContent` and the AWML backend.
   AES70.js's own comment notes some devices answer `BadMethod` for methods added in newer
   AES70 revisions (`fetch_device_content.js:84-86`).

10. **ONo 100 is the root block, hardcoded.** ONo 1 = DeviceManager, ONo 4 =
    SubscriptionManager. User objects ≥ 4096. [VERIFIED §1 steps 3, 6, 10]

11. **`GetMembers` must return correct `ClassIdentification` inline.** The controller builds
    the entire tree from that one response and never re-checks. [VERIFIED §1 step 3]

12. **Every ClassID must start with level 1 (`OcaRoot`)** or `find_best_class` returns
    `null` and object allocation throws. [VERIFIED `remote_device.js:353-362`]

13. **Roles must be non-empty**; duplicates within one block get silently renumbered by the
    UI but fail the conformance suite. [VERIFIED §1 step 5]

14. **Multiple PDUs per message and split TCP reads are normal, not edge cases.** Observed
    a single message carrying 21 commands. [VERIFIED §1 step 11]

15. **Copy the request handle into its response.** Treat the 32-bit handle
    as opaque. An unsolicited response on a reliable connection can close
    the session.
    [Controller response handling](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/src/controller/client_connection.js#L280-L286).

16. **A `Response` with `paramCount == 0` but a non-empty parameter block throws**
    (`response.js:36-40`). Keep `paramCount` and the payload consistent — likewise for
    `Command` (`command.js:71`).

17. **Batched PDUs in one message must all be the same type** (`encode_message.js:11-12`)
    and KeepAlives are never combined with anything (`message_generator.js:36-38,96`); a
    KeepAlive message with `messageCount != 1` is rejected outright.

18. **`GetOwner` is `OcaWorker` method `2.10`, not `2.1`.** Caught this the hard way — the
    conformance suite flagged my mock. [VERIFIED `ControlClasses/OcaWorker.js:36`]

19. **IPv4 only for discovery.** The Explorer's mDNS path drops v6-only services. [VERIFIED
    `discovery.js:4-11`]

20. **`OcaNotificationDeliveryMode.Normal == 1`** (not 0) —
    `types/OcaNotificationDeliveryMode.js`. The enum also has `Reliable = 1` and `Fast = 2`
    as aliases of `Normal`/`Lightweight`.

---

## 5. Reference implementations

No Rust AES70/OCA stack exists — `crates.io` returns nothing for `aes70` or `ocp1`, and the
`oca-*` crates there are unrelated ("Overlays Capture Architecture"). The field is open.

| Project | Lang | Side | Architecture in one line |
|---|---|---|---|
| [PADL/SwiftOCA](https://github.com/PADL/SwiftOCA) | Swift | **both** | Best prior art: `SwiftOCA`/`SwiftOCADevice` split over a shared class layer; per-class types built from property wrappers (`@OcaProperty`, `@OcaDeviceProperty`), changes surfaced as `AsyncSequence`; explicit `ClassRegistry`. Apache-2.0, actively maintained. |
| [OCAAlliance/OcaToolsAndDemos](https://github.com/OCAAlliance/OcaToolsAndDemos) | C++ | both | **The OCA Alliance reference implementation.** "OCALite" hand-written class hierarchy; contains **OCTT**, the AES70 device compliancy test tool. Authoritative but stale (last push 2023-01). |
| [DatanoiseTV/aes70-esp-idf](https://github.com/DatanoiseTV/aes70-esp-idf) | C | device | Cleanest small-footprint design: **static class-descriptor table + handler function pointers**; adding a class = registering a descriptor. MIT, young (2026). |
| [tschiemer/ocac](https://github.com/tschiemer/ocac) | C99 | device | Static C class skeletons with a clean `src/` (protocol core) vs `impl/` (class model) seam; UDP/TCP/TLS/WS + mDNS. Abandoned 2020 but the seam is worth reading. |
| [DeutscheSoft/AES70.js](https://github.com/DeutscheSoft/AES70.js) | JS | controller | Our ground truth. Control classes **generated from the standard's XMI**; `define_custom_class.js` for runtime class definition. GPL-2.0. |
| [AES70py/aes70py](https://github.com/AES70py/aes70py) | Python | controller | Runtime class factory — `make_control_class.py` builds classes from descriptor tables. MIT. |
| [DeutscheSoft/libaes70.NET](https://github.com/DeutscheSoft/libaes70.NET) | C# | controller | Codegen from XMI. MIT. |
| [ChristianAhrens/NanoOcp](https://github.com/ChristianAhrens/NanoOcp) | C++17 | client + minimal server | Per-device prebuilt command-definition structs, no generic class model. License metadata conflicts (GPL-3.0 vs LGPL-3.0) — **UNVERIFIED**, check before borrowing. |
| [escalonely/AES70_OCP1_StringGenerator](https://github.com/escalonely/AES70_OCP1_StringGenerator) | C++/JUCE | tooling | Emits OCP.1 PDUs as copy-pasteable binary strings — **good source of hand-checkable wire test vectors**. |

**Architectural takeaway for our Rust stack:** nothing in the prior art uses dynamic
dispatch for the class hierarchy. AES70 dispatch is `(ONo, MethodID{DefLevel, MethodIndex})`
→ table lookup, and inheritance lives in the ClassID byte string, not in the type system. A
build-time generator emitting one struct per class plus a `&'static [ClassDescriptor]`
registry matches both the protocol and Rust's strengths better than trait objects.

### Machine-readable class model

The Stack generates the protocol declarations it needs from the pinned
AES70-2 and AES70-3 machine-readable annexes. The files are local inputs.
The [model regeneration guide](README.md) records the source revisions,
checksums, and generation commands. The
[AES70 Online Class Reference](https://docs.deuso.de/AES70-OCC/index.html)
provides a navigable view for checking an individual class.
[OCA Alliance standards directory](https://ocaalliance.github.io/aes70.html).

The Alliance's [ExtensionClasses repository](https://github.com/OCAAlliance/ExtensionClasses)
provides a schema for describing vendor extension classes. The base
Stack model uses the AES70 annexes.

---

## 6. How to run AES70 Explorer on Linux

**Yes, it runs on Linux.** [VERIFIED — done on this machine, Arch Linux, Node v22.23.1.]
The Electron packaging targets `zip` for Linux
(`aes70explorer/src/electron/electron-builder.json`), but the simplest path is the NodeJS
server, which serves the *identical* web UI that the Electron shell just wraps in a
`BrowserWindow` pointed at `http://localhost:8080` (`src/electron/index.js:18`).

### Install

```bash
git clone https://github.com/DeutscheSoft/aes70explorer.git
cd aes70explorer
git submodule update --init          # REQUIRED: pulls AWML and aux-widgets into htdocs/
cd src/nodejs
npm ci
```

The submodules are not optional — `htdocs/js/remote_backends.js` imports
`../AWML/src/backends/aes70.js`, and without them the UI loads but cannot connect.
`htdocs/js/AES70.es5.js` (the bundled AES70.js) *is* checked in, so no build step is needed.

### Run

```bash
# with mDNS discovery (default)
node server.js --port 8080

# or point it straight at our device, skipping discovery entirely
node server.js --no-mdns tcp:127.0.0.1:65000
```

Then open <http://localhost:8080>. Options: `--port/-p` (default 8080), `--bind` (default
0.0.0.0), `--htdocs`, `--mdns` / `--no-mdns`, `--manual-devices` / `--no-manual-devices`
(`src/nodejs/server.js:10-38`).

Positional arguments are static destinations, parsed as `[protocol:]host:port` with
`protocol` defaulting to `tcp` (`server.js:62-95`). This is the recommended way to test.

With a configured static destination, the Explorer lists it in
`/_api/destinations`. The mock-device run completed the heartbeat,
enumeration, gain write and property-notification exchange through the
tunnel.

### ⚠ mDNS auto-discovery is unreliable on Linux

[VERIFIED — reproduced] The Explorer uses `dnssd@0.4.1`, a **pure-JS mDNS stack that binds
UDP 5353 itself**. On any normal Linux desktop `avahi-daemon` already owns that port. I
published a real service with
`avahi-publish-service "RustMockDevice" _oca._tcp 65000 "txtvers=1" "protovers=4"`;
`avahi-browse -rtp _oca._tcp` resolved it correctly on both `lo` and `docker0`, but the
Explorer's `/_api/destinations` stayed `[]` for 25+ seconds. `ss -lunp` confirmed the node
process and avahi both bound to 5353, with the multicast replies going to avahi.

**Workaround (use this for acceptance testing):** skip discovery.

- `node server.js --no-mdns tcp:<ip>:<port>` — static destination, or
- the "add device" button in the UI (`PUT /_api/destinations/<name>`,
  `htdocs/js/devices.js:69-93`), enabled by default via `--manual-devices`.

Stopping `avahi-daemon` would presumably let `dnssd` work, but that breaks the rest of the
desktop and is not worth it. Our device should still advertise `_oca._tcp` properly —
other controllers (and the Electron build on other platforms) rely on it — we just should
not make our acceptance test depend on the Explorer's discovery path.

### Run the device conformance suite

Use the Stack's [acceptance-testing guide](../dev/acceptance-testing.md) to
prepare the separately distributed AES70.js test runner and invoke the
host or Zephyr harness. It exercises tree discovery, paths, role maps,
concurrent locking, property changes and callback handling, then repeats
the cases with TCP fragmentation. On the project mock, the suite identified
a missing `GetOwner` response during tree validation.

The standalone `printDevice` CLI can also inspect the full tree. See the
[controller test runner](https://github.com/DeutscheSoft/AES70.js/blob/bb92bb16decea3d2c5eb090d9c5e69e0d8d23338/tests/device.js).

### Other tools worth knowing

- **OCTT** (AES70 Compliancy Test Tool) — Windows, in
  [OcaToolsAndDemos](https://github.com/OCAAlliance/OcaToolsAndDemos); tests a device
  against the minimum AES70 implementation spec.
- **OCP.1 Wireshark dissector** (`OCP.1.lua`) —
  <https://ocaalliance.github.io/downloads.html>. Legacy (pre-Wireshark 4.0) but useful for
  framing bugs.
- **Focusrite RedNet Virtual OCA Device** — a reference *device* simulator (Windows,
  freeware) on the same downloads page; handy for diffing our behaviour against a known-good
  device.
