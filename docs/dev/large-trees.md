# Large Device trees

The [large-tree description](../../crates/oca-factory/tests/fixtures/large-tree.yaml)
contains **3,003 objects**. The Root Block holds 60 groups of 50 objects. The
deepest Role path is `Group 60/Controls/Block 8/State`, four containment levels
below the Root Block. Each group combines `OcaBlock`, `OcaGain`,
`OcaPanBalance`, `OcaSwitch` and `OcaMute`. The two managers and the Root
Block complete the count.

Regenerate the YAML or verify the committed bytes from the repository root.

```bash
yaml=crates/oca-factory/tests/fixtures/large-tree.yaml
python3 tools/generate_large_tree.py | cmp - "$yaml"
python3 tools/generate_large_tree.py > "$yaml"
```

## Reproduce the host measurements

```bash
yaml=crates/oca-factory/tests/fixtures/large-tree.yaml
scripts/measure-large-tree.sh "$yaml" host
scripts/measure-large-tree.sh "$yaml" ffi
/usr/bin/time -p cargo test --locked
```

The host measurements use Ubuntu x86-64, a Core i7-12700H and rustc 1.93.0.
The script runs each case three times in release mode. The codegen timer
includes reading, parsing, validating and emitting Rust into a string.
The factory build timer stops when the Device is ready to serve.
GNU `time` reads peak RSS of a fresh build-only process. The server-side
timings use pre-encoded commands and time `Device::feed` through the transmit
callback. Each sample averages 100 calls per recursive query, 1,000 per Role
path and 10,000 per last-ONo Get. The TCP Controller times connect through the
last result. It lists the Root Block recursively, then reads
ClassIdentification, Role, Label where defined, and every value+range getter
on all objects, including the three mandatory objects. The Device process's
`VmHWM` comes from Linux `/proc`.

The FFI measurements warm dependencies and clean only the `oca-ffi` release
package before each timed build. The timer includes Cargo, codegen and Rust
compilation. The script sizes the archive and the linked `oca-host` ELF, which
reports the sections actually linked by the C host. Relative `OCA_DEVICE_YAML`
paths passed to Cargo are resolved at the repository root.

For the baseline, copy the fixture, measurement examples and script into a
disposable extraction of `9d497e4`. Run the same host commands there. The base
build script always reads `realistic.yaml`, so for the large FFI runs only,
supply the fixture at that path in the extraction. This changes the input
without changing the original build script, runtime or generator.

```bash
base=target/large-tree-base
mkdir -p "$base"
git archive 9d497e4 | tar -xf - -C "$base"
for file in "$yaml" crates/oca-factory/examples/measure_tree.rs \
    crates/oca-codegen/examples/measure_codegen.rs scripts/measure-large-tree.sh; do
  install -D "$file" "$base/$file"
done
(
  cd "$base"
  /usr/bin/time -p cargo test --locked
  scripts/measure-large-tree.sh "$yaml" host
  sed '/export OCA_DEVICE_YAML=/a\          cp "$yaml" crates/oca-factory/examples/realistic.yaml' \
    scripts/measure-large-tree.sh > measure-base.sh
  bash measure-base.sh "$yaml" ffi
)
```

### Release results through `dd419bf`

Each group of three values is in run order. Sizes are bytes unless specified.

| Measurement | Base `9d497e4` | Indexed tree and in-place FFI |
| --- | ---: | ---: |
| Factory read, parse, validate and build (µs) | 49,782 / 40,369 / 40,617 | 22,062 / 27,575 / 23,789 |
| Factory build-only peak RSS (KiB) | 5,724 / 5,732 / 5,924 | 5,920 / 5,928 / 6,044 |
| Factory build in the local query process (µs) | 41,941 / 40,762 / 40,836 | 25,253 / 21,196 / 21,497 |
| Codegen (µs) | 39,627 / 29,651 / 33,862 | 27,106 / 26,945 / 23,266 |
| By-value generated Rust source | 1,936,308 each | 1,936,487 each |
| Root `GetMembersRecursive` (ns) | 11,833,881 / 11,833,574 / 11,833,082 | 223,731 / 224,577 / 223,273 |
| Group 60 `GetMembersRecursive` (ns) | 11,550,775 / 11,507,925 / 11,501,058 | 28,343 / 25,763 / 28,324 |
| Deepest `FindActionObjectsByRolePath`, all result flags (ns) | 29,731 / 29,891 / 29,608 | 1,817 / 1,845 / 1,893 |
| Last ONo (7095) `GetRole` (ns) | 1,883 / 1,878 / 1,878 | 328 / 330 / 337 |
| Response frames, root / inner / Role path / last Get | 58,822 / 984 / 61 / 27 in every run | 58,822 / 984 / 61 / 27 in every run |
| Factory TCP enumeration wall time (µs) | 474,579 / 426,810 / 466,864 | 381,250 / 404,847 / 386,834 |
| Factory TCP enumeration objects / command requests / largest response frame | 3,003 / 11,408 / 58,822 in every run | 3,003 / 11,408 / 58,822 in every run |
| Factory Device peak RSS through TCP enumeration (KiB) | 7,116 / 7,076 / 7,152 | 7,264 / 7,224 / 7,172 |
| FFI build, default (s) | 0.54 / 0.53 / 0.54 | 0.50 / 0.49 / 0.48 |
| FFI build, large (s) | 43.76 / 43.07 / 43.44 | 8.48 / 8.53 / 8.47 |
| FFI build peak RSS, default (KiB) | 122,524 / 122,072 / 122,504 | 121,180 / 121,056 / 120,776 |
| FFI build peak RSS, large (KiB) | 460,584 / 463,364 / 453,268 | 316,924 / 317,632 / 317,468 |
| FFI archive, default / large | 8,651,122 / 10,689,036 each | 8,679,094 / 10,248,720 each |
| Linked default ELF .text / .data / .bss | 335,593 / 17,128 / 78,624 each | 352,345 / 10,120 / 86,136 each |
| Linked large ELF .text / .data / .bss | 1,014,745 / 1,128,416 / 10,080,640 each | 964,297 / 566,440 / 2,538,064 each |
| Linked large ELF .data + .bss | 11,209,056 each | 3,104,504 each |
| Large `SESSION_BUFFER` / `DEVICE_BUFFER` / `SESSION_PDU_BUDGET` | 1,189,888 / 513,024 / 594,944 each | 131,072 / 513,024 / 65,536 each |
| Large eight session buffers + device buffer | 10,032,128 each | 1,561,600 each |
| Large object storage (ELF `OBJECTS` symbol) | 927,952 in .data each | 927,952 in .bss each |
| Host startup under a 256 KiB stack limit | Exit 139, large release archive | Opens successfully, large debug archive |
| Full default-member tests (debug), first invocation / warm (s) | 732 passed, 6 ignored. 14.44 / 2.96 | 737 passed, 6 ignored. 8.96 / 2.74 |

The baseline pilot used the local query and codegen commands before the
three-run loop. Its factory build was 48,481 µs. Its root, inner, Role path and
last Get averaged 11,955,539 / 11,498,928 / 29,455 / 1,874 ns with the same four
frame sizes. Codegen took 23,645 µs. The ignored tests are three
`oca-net` mDNS tests, two `oca-factory` mDNS tests and an `oca-core` doctest
already ignored on the base. The measurement programs are examples.

### Staged index measurements

Run `cargo build --locked --release -p oca-factory --example measure_tree`, then
`target/release/examples/measure_tree local "$yaml" OPERATION` three times
per row. These samples were taken after the index change, before the final
full run. Factory build time is also printed as part of each operation's setup.

| Operation | Measured operation (in run order) | Setup build (µs) |
| --- | ---: | ---: |
| `build` | 21,329 / 30,582 / 22,659 µs | same |
| `root-members` | 223,680 / 223,454 / 223,218 ns | 21,465 / 20,964 / 24,295 |
| `inner-members` | 27,211 / 25,994 / 25,484 ns | 21,184 / 21,264 / 21,232 |
| `role-path` | 1,842 / 1,852 / 1,872 ns | 20,940 / 21,228 / 21,078 |
| `last-get` | 339 / 359 / 327 ns | 21,009 / 25,425 / 21,363 |

### Host stack check

The size of the baseline object storage alone was about 906 KiB. The base
release archive opened a session with the normal host stack and failed under
a 256 KiB limit. With field-by-field construction the same cap allows startup
and a full TCP enumeration through the debug C host. A minimal boot probe
can be linked against either archive.

```bash
OCA_DEVICE_YAML="$yaml" cargo build --locked -p oca-ffi --no-default-features
cc -std=c11 -I crates/oca-ffi/include -x c - -x none \
  target/debug/liboca_ffi.a -lm -o target/large-tree-boot <<'C'
#include <stdio.h>
#include "oca_ffi.h"

int main(void)
{
    uint32_t session = oca_session_open(0);
    if (!session) {
        return 1;
    }
    printf("opened session %u for %zu objects\n", (unsigned)session, OCA_OBJECT_COUNT);
    oca_session_close(session);
    return 0;
}
C
(ulimit -c 0; ulimit -s 256; target/large-tree-boot)
```

To repeat the full C-host enumeration, link `oca-host.c` as in the measurement
script, using the large debug archive. Start it with `--port 65001` inside the
same stack limit and run
`target/release/examples/measure_tree tcp 127.0.0.1:65001`. The two debug C-host
enumerations took 328,618 and 298,821 µs. Both returned all 3,003 objects and
11,408 successful command replies with a largest frame of 58,822 bytes.
The committed [property workload](#propertychanges-load-and-scaling) also
checks two Controllers holding a PropertyChanged subscription on each of
the 3,003 objects simultaneously.

## Limits

| Resource | Current limit and evidence |
| --- | --- |
| Inbound framing | The derived session buffer reaches 131,072 bytes. This admits a `PduSize` of 131,071 bytes plus the sync byte. From 329 objects, the 65,536-byte margin gate equals the default AES70.js batch cap. CI observed 65,529 bytes at 3,003 objects. The host's fixed 65,536-byte buffer admits a `PduSize` of 65,535 bytes. Individual commands and Controller configurations above the default batch size may require a larger session buffer. |
| Outbound marshalling | The large generated buffer has 192,384 parameter bytes and 256,512 outbound bytes. The Root Block's response uses 58,802 parameter bytes and 58,822 framed bytes (`PduSize` 58,821). The parameter region alone can hold 6,011 entries at the derivation's conservative 32 bytes per entry. Regenerating for a larger tree expands both regions. A short region returns status 14 (`BufferOverflow`) with zero parameters. The factory uses 384,384 total bytes and 144,144 parameter bytes for this description. |
| Wire list counts | `GetMembersRecursive` can encode up to 65,535 descendants, or 65,538 objects including the three mandatory objects. At 65,536 descendants it returns `BufferOverflow`; the wire count is checked before members are encoded. A Role path's returned container list has the same `u16` bound. |
| YAML parse/build | With the same shape, 925 groups (46,253 objects) parse, validate and build on the host. A 926th group (46,303 objects) exceeds the parser's 250,000-node budget. The 925-group builds took 390,028 and 333,749 µs with 33,448 and 33,652 KiB peak RSS. The 926-group attempts each took 0.25 s with 24,060 and 23,808 KiB peak RSS. The node ceiling depends on description shape. Run `python3 tools/generate_large_tree.py --groups 925` and `--groups 926` into separate files, then use `measure_tree local FILE build` on each. |
| Stack | 3,003 objects passed the host's 256 KiB startup limit and the Zephyr 262,144-byte probe, with a 28,024-byte high-water mark in CI. The embedded initializer uses chunks of at most 32 objects and prepares the object references in place. The number of chunks increases with tree size. The bounded stack cost of in-place sorting and the target ABI still apply. |
| RAM | 3,003 objects use 3,573,256 bytes of linked host ELF .data + .bss with capacity for two Controllers. The linked .text / .data / .bss sections are 967,753 / 1,035,192 / 2,538,064 bytes. The major RAM items are 1,561,600 bytes of buffers, 927,952 of objects, 264,264 of Nodes, 48,048 of object references and 769,144 of subscription storage. For the same mix beyond the framing ceiling, allow about 840 additional static bytes per object on this ABI, then check the target linker map and reserve room for the C shim and network stack. The fitting object count depends on available RAM and the class mix. |
| Concurrent subscriptions | The factory and embedded seam reserve twice the greater of 64 and the object count, with that greater value as each session's quota. At 3,003 objects this allows 6,006 subscriptions total and 3,003 per Controller. At 21 objects the per-session allowance is still 64. The fixed table returns `BufferOverflow` at either limit. Counters track up to 16 sessions without allocating. Each tracked session checks its quota without scanning subscriptions. A general-purpose registry with additional sessions can still count those sessions on demand. |
| Oracle deadline | Each plain or fragmented pass has 60 s in the pinned oracle. Both the host factory and tuned Zephyr passed the full oracle at 3,003 objects, the largest tested size. On Zephyr both passes and process overhead together took 10.529 s, leaving at least 49.471 s of the 60 s per-pass budget. See the [CI results below](#pinned-image-results-on-b62a349). |

## Two Controllers per tree

```bash
PROPERTY_LOAD_MODE=two-controllers scripts/measure-property-load.sh host 60
PROPERTY_LOAD_MODE=two-controllers scripts/measure-property-load.sh ffi 60
```

This wire test opens two TCP sessions. Controller A subscribes to
PropertyChanged on all 3,003 objects and Controller B subscribes to one.
A then tries to add a distinct property-specific subscription and gets
`BufferOverflow` while the shared table has space. B fills its quota and
both Controllers receive and validate the same Gain notification. Both
runtimes previously returned `BufferOverflow` on B's first AddSubscription2.
With the fix, host runs took 12,611 / 15,777 / 13,021 µs and the release C
host linked against the large generated FFI build took 41,639 / 41,001 /
45,622 µs. The table remains static in FFI. Its symbol grew from 384,504
to 769,144 bytes on the x86-64 ABI, an increase of 384,640 bytes including
the 256 bytes for session counters. The C host's linked .data + .bss
grew from 3,188,616 to 3,573,256 bytes on that ABI. Use `nm -S` to read the
registry symbol and `size -A` to read .data and .bss from the release C host
produced by the command above.

## PropertyChanges load and scaling

```bash
scripts/measure-property-load.sh ffi
scripts/measure-property-load.sh ffi-debug
scripts/measure-property-load.sh host
```

The example subscribes to PropertyChanged on every object, then pipelines
Get and Set calls in batches of up to 128. It tries every property with
both accessors. For ranged properties it writes min, max and the original
value. Other writable properties get an alternate value and the original
value. It verifies every successful Set's CurrentChanged notification and
reads the value back. Declared but unsupported getters or setters are
counted separately in this workload. The example measures wall time from
the first subscription to the last readback and samples the Device's
Linux scheduler CPU counter over the same period. CPU time includes the
Device's TCP work. It excludes time spent waiting off-CPU.

The base is `dd419bf`. To reproduce the FFI baseline, extract that commit
and copy in the current example and script before building. The base factory
failed at the 65th subscription on the 503-object fixture, returning
`BufferOverflow` for ONo 4157. The indexed factory now reserves the object
count when it exceeds 64. The embedded profiles below use the same C host
on Linux. The host factory rows use release mode.

| Objects | Command requests | Verified notifications | Unavailable properties | Largest input frame (B) | Largest response frame (B) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 503 | 12,149 | 4,518 | 501 | 3,594 | 9,822 |
| 1,003 | 24,249 | 9,018 | 1,001 | 3,594 | 19,622 |
| 2,003 | 48,449 | 18,018 | 2,001 | 3,594 | 39,222 |
| 3,003 | 72,649 | 27,018 | 3,001 | 3,594 | 58,822 |

| Runtime and phase | Objects | Wall (µs) | Subscribe (µs) | Device CPU (ns per command) |
| --- | ---: | ---: | ---: | ---: |
| FFI release, base | 503 | 111,717 / 116,469 / 114,696 | 8,384 / 8,576 / 8,973 | 8,854 / 9,160 / 9,073 |
| FFI release, base | 1,003 | 233,856 / 226,073 / 227,618 | 13,253 / 9,034 / 10,742 | 9,341 / 9,029 / 9,103 |
| FFI release, base | 2,003 | 492,976 / 478,122 / 478,069 | 22,930 / 22,220 / 24,237 | 9,869 / 9,573 / 9,584 |
| FFI release, base | 3,003 | 753,286 / 753,844 / 753,501 | 37,007 / 38,343 / 37,861 | 10,079 / 10,095 / 10,087 |
| FFI release, indexed | 503 | 110,702 / 102,478 / 102,582 | 6,932 / 3,444 / 3,797 | 8,764 / 8,137 / 8,156 |
| FFI release, indexed | 1,003 | 202,313 / 205,224 / 208,262 | 6,399 / 7,147 / 8,385 | 8,068 / 8,116 / 8,260 |
| FFI release, indexed | 2,003 | 411,957 / 412,736 / 410,647 | 14,892 / 17,552 / 12,417 | 8,224 / 8,250 / 8,150 |
| FFI release, indexed | 3,003 | 615,670 / 616,031 / 624,717 | 20,129 / 20,069 / 21,826 | 8,182 / 8,199 / 8,305 |
| FFI debug, base | 503 | 214,285 / 210,582 / 212,609 | 20,707 / 14,167 / 17,769 | 17,310 / 17,024 / 17,221 |
| FFI debug, base | 1,003 | 535,225 / 529,661 / 534,321 | 46,512 / 45,461 / 45,300 | 21,730 / 21,499 / 21,726 |
| FFI debug, base | 2,003 | 1,423,276 / 1,399,835 / 1,395,138 | 160,130 / 157,081 / 156,591 | 29,086 / 28,576 / 28,509 |
| FFI debug, base | 3,003 | 2,663,176 / 2,711,298 / 2,727,091 | 320,386 / 322,699 / 327,999 | 36,336 / 37,011 / 37,224 |
| FFI debug, indexed | 503 | 167,694 / 164,254 / 162,535 | 11,186 / 5,830 / 6,058 | 13,523 / 13,166 / 13,100 |
| FFI debug, indexed | 1,003 | 326,996 / 325,729 / 323,474 | 11,752 / 13,240 / 11,941 | 13,185 / 13,156 / 13,063 |
| FFI debug, indexed | 2,003 | 650,511 / 648,289 / 667,824 | 23,660 / 23,306 / 23,736 | 13,091 / 13,101 / 13,422 |
| FFI debug, indexed | 3,003 | 977,333 / 964,702 / 985,418 | 34,938 / 35,178 / 35,178 | 13,132 / 13,002 / 13,264 |
| Factory, indexed | 503 | 26,654 / 23,944 / 33,778 | 1,197 / 1,067 / 1,154 | 2,560 / 2,180 / 2,276 |
| Factory, indexed | 1,003 | 63,734 / 64,567 / 72,345 | 2,064 / 1,875 / 2,046 | 2,408 / 2,345 / 2,367 |
| Factory, indexed | 2,003 | 130,534 / 70,213 / 138,962 | 3,551 / 3,157 / 4,045 | 2,418 / 2,082 / 2,312 |
| Factory, indexed | 3,003 | 111,374 / 124,079 / 117,377 | 5,341 / 6,282 / 5,088 | 2,302 / 2,194 / 2,211 |
| Factory, indexed, serve thread only | 503 | 33,457 / 26,228 / 33,269 | 1,147 / 1,127 / 1,272 | 999 / 931 / 1,597 |
| Factory, indexed, serve thread only | 1,003 | 63,883 / 54,837 / 40,022 | 2,147 / 1,821 / 1,669 | 1,011 / 977 / 946 |
| Factory, indexed, serve thread only | 2,003 | 98,629 / 97,788 / 98,970 | 2,763 / 3,745 / 4,204 | 1,020 / 948 / 983 |
| Factory, indexed, serve thread only | 3,003 | 157,421 / 144,112 / 196,901 | 5,459 / 4,973 / 5,798 | 985 / 984 / 1,063 |

All three samples are shown in run order. The earlier factory series
sampled only the serve thread and is reproducible with
`OCA_LOAD_ALL_THREADS=0 scripts/measure-property-load.sh host`. The current
factory runner sums all Device threads. The initial 503-object release
FFI pilot took 123,320 µs, including 8,477 µs for subscriptions, at
9,737 ns of Device CPU per command.

The debug FFI base rose from about 17 to 37 µs of Device CPU per command
across the size range. Indexed debug samples stay near 13 µs. At 3,003
objects the debug wall median fell from 2.71 s to 0.977 s, and subscription
time from 323 ms to 35 ms. The emitter index removes full-table searches
on default admission and fan-out. Reused slots preserve delivery order
and classic wildcard matching. The fixed table uses an extra 84,112 bytes
on the measured FFI ABI.

## Pinned-image results on `dd419bf`

Run 47004265765 passed the default realistic golden comparison and memory
gates and passed both runtimes in the host multi-runtime step. Plain and
fragmented PropertyChanges took 900 and 1,883 ms on the shipping Zephyr
build, and 900 and 2,153 ms on the traced build. Both host runtimes reported
a 32 ms plain CheckTree and a 63 ms plain PropertyChanges.

| Large Zephyr test | Plain | Fragmented |
| --- | --- | --- |
| CheckTree | OK, 4,319 ms | Failed with CloseError. The log later printed an unlabelled OK at 4,682 ms. |
| CheckPath | OK, 3,181 ms | OK, 3,508 ms |
| CheckRoleMap | OK, 3,298 ms | OK, 3,461 ms |
| Locking | OK, 9,960 ms | OK, 9,983 ms |
| PropertyChanges | Test times out | Test times out |
| CheckCallbackMethod | No verdict before the deadline | The console printed OK at 179 ms just after the fragmentation header. |

The fragmented CheckTree error stack ends in the timed-out plain
PropertyChanges test's `close_device`. The suite had already started
the fragmented pass when the old connection closed. In total the step
exited 2 after 120,421 ms, with a largest inbound `PduSize` of 65,529 bytes
against a 65,536-byte budget and a 131,072-byte framing buffer. The Zephyr
stack high-water mark was 28,024 bytes in the 262,144-byte probe window.
The summary reported 3,003 objects. Both Explorer proxy processes exited
1 on Node 18.19.1 with `Cannot redefine property: Role` in
`GetPropertySync`. Neither completed its property pass, so timing, count
and peak RSS were unavailable in that step. [CI run 47004265765](https://github.com/teq-nn/oca_rust_opus/actions/runs/47004265765).

## Pinned-image results on `44d9d96`

Run 47010147249 took about 24 minutes. The realistic golden comparison,
memory gates and host multi-runtime step all passed. In the shipping
Zephyr pass, plain CheckCallbackMethod, CheckRoleMap and Locking took
180, 300 and 780 ms. Plain and fragmented PropertyChanges took 900 and
1,978 ms on the shipping build and 1,080 and 2,055 ms on the traced one.
[CI run 47010147249](https://github.com/teq-nn/oca_rust_opus/actions/runs/47010147249).

All times below are milliseconds. Each pair is plain / fragmented. The
whole time includes both passes and their startup and cleanup.

| Host objects | Result, whole | CheckTree | CheckPath | CheckRoleMap | Locking | PropertyChanges | CheckCallbackMethod |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 503 | Pass, 5,192 | 53 / 508 | 39 / 390 | 45 / 445 | 99 / 1,004 | 466 / 936 | 17 / 178 |
| 1,003 | Pass, 5,932 | 73 / 476 | 62 / 473 | 53 / 445 | 139 / 1,054 | 729 / 1,219 | 16 / 176 |
| 1,503 | Pass, 6,329 | 108 / 545 | 72 / 407 | 77 / 481 | 159 / 990 | 951 / 1,297 | 12 / 166 |
| 2,003 | Pass, 7,044 | 128 / 575 | 82 / 530 | 76 / 466 | 212 / 1,073 | 1,128 / 1,507 | 11 / 179 |
| 3,003 | Pass, 7,915 | 192 / 555 | 102 / 454 | 121 / 556 | 275 / 1,143 | 1,507 / 1,774 | 12 / 141 |

| Zephyr objects | Result, whole | CheckTree | CheckPath | CheckRoleMap | Locking | PropertyChanges | CheckCallbackMethod |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 503 | Pass, 27,659 | 958 / 1,280 | 720 / 1,097 | 720 / 1,124 | 1,980 / 2,375 | 6,781 / 7,290 | 180 / 296 |
| 1,003 | Pass, 48,603 | 1,677 / 2,134 | 1,259 / 1,661 | 1,258 / 1,600 | 3,540 / 3,905 | 13,442 / 13,867 | 179 / 293 |
| 1,503 | Pass, 68,409 | 2,279 / 2,736 | 1,680 / 2,007 | 1,679 / 2,058 | 5,041 / 5,167 | 20,041 / 20,521 | 180 / 301 |
| 2,003 | Pass, 89,409 | 2,998 / 3,387 | 2,340 / 2,556 | 2,218 / 2,543 | 6,720 / 6,833 | 26,527 / 27,061 | 178 / 302 |
| 3,003 | Timeout, 120,556 | 4,317 / CloseError | 3,239 / 3,529 | 3,297 / 3,458 | 9,722 / 10,009 | Timeout / Timeout | No verdict / 178 |

Both gates passed at all five sizes. The corresponding peak PduSizes
were 65,521 / 65,527 / 65,527 / 65,527 / 65,529 bytes, and the stack
high-water mark was 28,024 bytes in every case. The largest verified
passing size was **3,003 on the host factory** and **2,003 on Zephyr**
with the original timing settings. At 3,003, the first four plain tests
took 20,575 ms. The sweep's roughly 13.2 ms per additional object
extrapolates to about 40 s for PropertyChanges alone. The elapsed time
above is consistent with the fixed 60 s deadline for each pass. The
fragmented CheckTree again reported the timed-out plain test's late
connection close.

The original full Zephyr TCP workload hit its 40 s guard (exit 124).
The Zephyr Explorer proxy hit its 120 s guard (exit 124). The host
proxy finished in 16,223 ms with 3,003 distinct objects, 28,235 successful
reads and 7,436 KiB device peak RSS. It exited 1 because the script counted
9,008 `NotImplemented` answers as failures. Those answers comprise 3,001
each for GetPorts and GetPortClockMap, 601 each for GetSignalPaths,
GetMostRecentParamSetIdentifier, GetGlobalType, GetONoMap and
GetDatasetObjects, and one for GetModelDescription. The per-method
counts were also reproduced with
`target/release/examples/property_load ADDRESS 3003 DEVICE_PID read-all`.

## Zephyr TCP latency

The shim was already requesting TCP_NODELAY. Its 100 ms socket poll
timeout is an upper bound for periodic session ticks. A ready socket
wakes it immediately. On Zephyr v4.4.2, the native TAP driver checks the
host descriptor without blocking, drains ready Ethernet frames, then
sleeps for 50 ms when the descriptor is empty. native_sim defaults to
100 system ticks per second. Kernel sleep rounding makes the effective
receive check interval about 60 ms. These settings explain the
60 ms multiples in the plain, 21-object timings above.
[Native TAP receive loop](https://github.com/zephyrproject-rtos/zephyr/blob/dccb09599635bdff17633fa7e9dab014b91dce90/drivers/ethernet/eth_native_tap.c),
[TAP Kconfig](https://github.com/zephyrproject-rtos/zephyr/blob/dccb09599635bdff17633fa7e9dab014b91dce90/drivers/ethernet/Kconfig.native_tap),
[system tick default](https://github.com/zephyrproject-rtos/zephyr/blob/dccb09599635bdff17633fa7e9dab014b91dce90/kernel/Kconfig).

The harness now polls TAP at 1 ms with 1,000 system ticks per second.
Local measurements used the pinned Zephyr source, 3,003 objects, and a
real-time native_sim with a Unix datagram Ethernet link through QEMU
user networking. This host lacks `/dev/net/tun`. The bridge replaced
only the host-facing Ethernet descriptor, leaving the TAP driver's
receive loop, Zephyr TCP/IP stack and Rust library in use. CI repeats
the original and tuned settings using `zeth`, without that bridge.
The Rust Controller example is built in release mode. The simulator
links the same debug Rust static library as in CI.
The intermediate run below changes only the TAP poll interval and
shows why changing the tick rate matters. No TCP window or packet pool
settings changed.

The probe sends 64 round-trip GetRole commands, then the same commands
in a single PDU. The property sample uses the first 16 objects after
discovering all 3,003. It checks 356 command replies and 132 notifications
per run, with 14 unavailable properties, 1,314 bytes largest input and
58,822 bytes largest output (including discovery). Sample wall time
starts at the first subscription. The CPU metric sums Device pthreads
and includes networking and other simulator work. All samples are in
run order and all time columns are in µs unless specified.

| TAP sleep / clock | Run | Serial total | RTT min / p50 / max | Batch total | Probe CPU (ns/command) | Property sample wall / subscribe | Sample CPU (ns/command) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 50 ms / 100 Hz | 1 | 3,839,528 | 59,442 / 59,994 / 60,253 | 62,877 | 438,422 | 479,087 / 59,304 | 36,991 |
| 50 ms / 100 Hz | 2 | 3,840,136 | 59,611 / 59,993 / 60,391 | 60,884 | 337,033 | 479,190 / 59,356 | 43,889 |
| 50 ms / 100 Hz | 3 | 3,840,031 | 58,977 / 59,997 / 60,959 | 60,927 | 366,827 | 478,638 / 58,791 | 35,117 |
| 1 ms / 100 Hz | 1 | 1,279,734 | 19,439 / 19,992 / 20,624 | 21,030 | 291,787 | 478,876 / 58,948 | 44,882 |
| 1 ms / 100 Hz | 2 | 1,279,741 | 19,409 / 20,025 / 20,446 | 21,228 | 286,892 | 438,409 / 58,821 | 42,448 |
| 1 ms / 100 Hz | 3 | 1,280,413 | 19,310 / 20,024 / 20,528 | 22,188 | 295,277 | 478,062 / 58,459 | 45,417 |
| 1 ms / 1,000 Hz | 1 | 492,175 | 1,731 / 1,994 / 44,188 | 2,985 | 448,162 | 345,011 / 41,354 | 86,357 |
| 1 ms / 1,000 Hz | 2 | 609,839 | 1,644 / 2,016 / 44,230 | 3,147 | 442,235 | 344,812 / 40,979 | 97,866 |
| 1 ms / 1,000 Hz | 3 | 287,782 | 1,460 / 2,002 / 42,343 | 3,017 | 305,920 | 347,320 / 41,411 | 96,771 |

The serial RTT median went from 60 ms to 20 ms to 2 ms as the polling
and tick settings changed. The tuned local runs still showed occasional
42–44 ms round trips on the bridged link. The application instrumentation
records wall time in poll with a Controller connected, recv, feed and
send. Send is generally included in feed and can block on TCP
backpressure, especially while returning the discovery list. Poll
includes both the device's wait for Ethernet receive and any Controller
idle time. Across the original run's six probe sessions, poll took
14,143,291 µs, recv 915 µs and feed 2,734,394 µs, including 2,712,349 µs
in send. For the three tuned latency sessions, poll was 563,703 /
647,729 / 326,239 µs, recv 246 / 304 / 203 µs, feed 4,789 / 3,827 /
3,752 µs, and send 2,321 / 1,931 / 1,934 µs. No connection reported a
TCP_NODELAY failure. The CI console artifacts carry these counters for
the native TAP runs and the oracle's per-test times show where any
remaining whole-pass time is spent.

The full Rust property workload also completed on the tuned bridged
link. Every run exercised all 3,003 objects and checked 72,649 command
replies and 27,018 notifications, with 3,001 unavailable properties.
Peak input and response frames were 3,594 and 58,822 bytes.

| Run | Wall (µs) | Subscribe (µs) | Device CPU (ns/command) | Poll (µs) | Recv (µs) | Feed (µs) | Send (µs) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 33,230,184 | 1,069,147 | 55,046 | 31,786,990 | 16,399 | 1,342,252 | 938,831 |
| 2 | 33,123,711 | 1,080,666 | 53,612 | 31,617,941 | 16,115 | 1,367,606 | 968,031 |
| 3 | 33,253,240 | 1,098,013 | 57,326 | 31,728,961 | 15,969 | 1,379,183 | 965,361 |

Omit `sample` from the property-load example's arguments to run the full
workload under the same controller. The simulator counters start with
the connection, so they also include discovery and teardown.

## Reproduce the pinned-image checks

```bash
yaml=crates/oca-factory/tests/fixtures/large-tree.yaml
export OCA_ZEPHYR_LARGE_BUILD_DIR=/workdir/target/large-zephyr-build
scripts/run-zephyr-conformance.sh --no-golden --property-load --yaml "$yaml"
scripts/run-zephyr-conformance.sh --enumerate --yaml "$yaml"
scripts/run-zephyr-conformance.sh --sweep
# Run this command inside the pinned image.
scripts/run-large-tree-host-conformance.sh
node --check scripts/explorer-enumerate.mjs
node --test scripts/explorer-enumerate.test.mjs
```

The Zephyr probe reconfigures the same build with the original and the
tuned settings, runs each workload three times per configuration with a
15 s guard per run, then restarts for the oracle. Both sweeps test 503,
1,003, 1,503, 2,003 and 3,003 objects. The Zephyr sweep starts with
the 3,003-object build it shares with the oracle and Explorer steps.
The host steps share a release Cargo build. A 135 s process guard
leaves the oracle's 60 s per pass in force. The job has a 40 minute
limit. Large-tree steps run independently of earlier failures, and the
final upload collects the consoles, timing counters and oracle logs.
The scripts use the bundled suite at `/opt/aes70js-testsuite` and fall
back to the existing `.reference/aes70js-testsuite` checkout. Zephyr uses
`realistic.yaml` when `--yaml` is omitted, even with `OCA_DEVICE_YAML` in
the caller's environment. `oca-ffi.cmake` intentionally ignores
`$ENV{OCA_DEVICE_YAML}` and passes a description to Cargo only when the
CMake variable `OCA_DEVICE_YAML` is set. Standalone Cargo builds still
accept that environment variable.

The headless script is an AES70.js proxy for Explorer enumeration. It
measures the Controller API over TCP. Browser rendering and GUI interaction
are outside this run. It waits for KeepAlive, verifies the Root Block and
both managers by ONo and ClassIdentification, and checks the distinct
object count against the factory. For each proxy class it uses the
[property model](../spec/class-model.json) derived from AES70-2 to
resolve the direct getter names, including inherited properties and
aliases. It groups getters across up to 16 objects per batch. The
summary counts successful reads, elapsed time and Device peak RSS.
It counts `NotImplemented` separately for listed optional methods and
for the two [known dispatch gaps](conformance-status.md#declared-members-and-coverage-limits),
by declaring class and getter. It fails on an unlisted `NotImplemented`,
any other getter error, a missing object, an unknown parent class or an
object-count mismatch. Both runtimes enumerate the full 3,003 objects, with a 120 s
guard on the host and a 180 s guard on Zephyr. The tuned serial and
batched round trips above leave room for the grouped getter workload
within that Zephyr guard. [AES70.js Controller API](https://docs.deuso.de/AES70.js/api/controller.html).

## Pinned-image results on `b62a349`

Run 47015965637 passed in about 17.5 minutes. The tuned TAP settings in
`prj.conf` also apply to the realistic shipping and traced conformance
images. The realistic golden comparison and both memory gates passed,
as did host multi-runtime conformance. The polling and tick changes
increase simulator wakeups when the link is idle. In a local
realistic build with an empty Unix datagram descriptor in place of TAP,
three 5 s samples summed CPU across the simulator's pthreads. Original
CPU time was 42.00 / 39.33 / 40.22 ms, with 1,011 / 1,013 / 1,016
scheduler slices. Tuned CPU time was 311.30 / 315.94 / 309.62 ms, with
15,148 / 15,141 / 15,146 slices. That is about 0.8% versus 6.2% of one
host CPU while idle. The native TAP measurements below show CPU cost
under load.
[CI run 47015965637](https://github.com/teq-nn/oca_rust_opus/actions/runs/47015965637).

Both runtimes passed every sweep size. Test times are plain / fragmented
milliseconds. Whole case time covers both passes and process overhead.
The standalone 3,003-object Zephyr case and the sweep both measured a
65,529-byte largest PduSize and a 28,024-byte stack high-water mark.
For the smaller Zephyr cases, PduSizes were 65,521 / 65,527 / 65,527 /
65,527 bytes and the stack high-water mark was 28,024 bytes throughout.

| Runtime | Objects | Whole | CheckTree | CheckPath | CheckRoleMap | Locking | PropertyChanges | CheckCallbackMethod |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Host | 503 | 5,191 | 53 / 512 | 38 / 491 | 45 / 419 | 106 / 978 | 438 / 956 | 14 / 153 |
| Host | 1,003 | 5,775 | 72 / 555 | 54 / 397 | 53 / 477 | 133 / 1,064 | 702 / 1,074 | 12 / 164 |
| Host | 1,503 | 6,315 | 103 / 563 | 71 / 443 | 79 / 433 | 161 / 1,085 | 898 / 1,280 | 10 / 168 |
| Host | 2,003 | 6,869 | 129 / 516 | 73 / 437 | 74 / 503 | 199 / 1,056 | 1,087 / 1,503 | 9 / 172 |
| Host | 3,003 | 8,160 | 175 / 591 | 94 / 471 | 115 / 502 | 295 / 1,126 | 1,517 / 1,904 | 9 / 167 |
| Zephyr sweep | 503 | 4,970 | 67 / 510 | 51 / 363 | 59 / 368 | 163 / 781 | 589 / 981 | 11 / 119 |
| Zephyr sweep | 1,003 | 6,063 | 107 / 458 | 79 / 411 | 89 / 438 | 278 / 884 | 932 / 1,112 | 11 / 167 |
| Zephyr sweep | 1,503 | 7,135 | 179 / 481 | 111 / 414 | 108 / 456 | 375 / 943 | 1,317 / 1,489 | 11 / 111 |
| Zephyr sweep | 2,003 | 8,068 | 219 / 536 | 126 / 411 | 136 / 515 | 472 / 929 | 1,638 / 1,826 | 11 / 127 |
| Zephyr sweep | 3,003 | 11,077 | 316 / 610 | 205 / 509 | 232 / 545 | 867 / 1,089 | 2,647 / 2,707 | 11 / 115 |
| Zephyr standalone | 3,003 | 10,529 | 310 / 558 | 198 / 469 | 232 / 552 | 709 / 1,018 | 2,356 / 2,711 | 12 / 124 |

All native TAP samples are in run order. Time columns are in µs unless
specified. Every property sample verified the expected 356 replies and
132 notifications.

| TAP sleep / clock | Run | Serial total | RTT min / p50 / max | Batch total | Probe CPU (ns/command) | Property sample wall / subscribe | Sample CPU (ns/command) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 50 ms / 100 Hz | 1 | 3,839,694 | 59,703 / 59,999 / 60,138 | 61,542 | 261,220 | 478,963 / 59,283 | 42,266 |
| 50 ms / 100 Hz | 2 | 3,839,704 | 59,745 / 59,994 / 60,124 | 61,466 | 251,181 | 479,228 / 59,461 | 41,219 |
| 50 ms / 100 Hz | 3 | 3,839,784 | 59,769 / 60,001 / 60,133 | 61,522 | 239,083 | 478,984 / 59,296 | 43,054 |
| 1 ms / 1,000 Hz | 1 | 127,764 | 1,314 / 2,000 / 2,584 | 3,372 | 138,463 | 15,139 / 1,413 | 35,479 |
| 1 ms / 1,000 Hz | 2 | 127,850 | 572 / 1,999 / 3,440 | 3,360 | 127,688 | 15,172 / 1,385 | 35,524 |
| 1 ms / 1,000 Hz | 3 | 127,855 | 1,851 / 1,999 / 2,034 | 3,365 | 130,725 | 15,292 / 1,385 | 35,728 |

The baseline counters totalled 14,195,924 µs in poll, 555 in recv and
2,749,734 in feed, including 2,724,626 in send. The tuned counters
totalled 408,429 µs in poll, 293 in recv and 160,465 in feed, including
141,985 in send. Both had zero TCP_NODELAY errors.

| Explorer proxy | Wall (ms) | Objects | Successful reads | Known gaps | Optional | Other failures | Device peak (KiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Host | 1,657 | 3,003 | 28,235 | 3,002 | 6,006 | 0 | 7,356 |
| Zephyr | 2,572 | 3,003 | 28,235 | 3,002 | 6,006 | 0 | 6,412 |

The run logged 9,008 `NotImplemented` answers per runtime. The table
applies the current labels to those per-method counts. GetPorts
(3,001) and GetModelDescription (1) are known gaps. GetPortClockMap
(3,001) and the five listed OcaBlock getters (601 each) are optional.
