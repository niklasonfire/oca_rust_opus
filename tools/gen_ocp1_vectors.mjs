// SPDX-FileCopyrightText: 2026 Niklas (niklasonfire)
// SPDX-License-Identifier: GPL-2.0-only

/*
 * Generates OCP.1 golden vectors by running the reference codec, AES70.js.
 *
 * Usage: node tools/gen_ocp1_vectors.mjs [checkout] > crates/oca-codec/tests/fixtures/aes70js_vectors.rs
 */
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const specifier = process.argv[2]
  ? pathToFileURL(resolve(process.argv[2], 'src'))
  : new URL('../.reference/AES70.js/src', import.meta.url);
const SRC = specifier.href;

const { encodeMessage } = await import(`${SRC}/OCP1/encode_message.js`);
const { KeepAlive } = await import(`${SRC}/OCP1/keepalive.js`);
const { Command } = await import(`${SRC}/OCP1/command.js`);
const { CommandRrq } = await import(`${SRC}/OCP1/commandrrq.js`);
const { Response } = await import(`${SRC}/OCP1/response.js`);
const { Notification2 } = await import(`${SRC}/OCP1/notification2.js`);
const { Notification } = await import(`${SRC}/OCP1/notification.js`);

const { OcaBoolean } = await import(`${SRC}/OCP1/OcaBoolean.js`);
const { OcaInt8 } = await import(`${SRC}/OCP1/OcaInt8.js`);
const { OcaInt16 } = await import(`${SRC}/OCP1/OcaInt16.js`);
const { OcaInt32 } = await import(`${SRC}/OCP1/OcaInt32.js`);
const { OcaInt64 } = await import(`${SRC}/OCP1/OcaInt64.js`);
const { OcaUint8 } = await import(`${SRC}/OCP1/OcaUint8.js`);
const { OcaUint16 } = await import(`${SRC}/OCP1/OcaUint16.js`);
const { OcaUint32 } = await import(`${SRC}/OCP1/OcaUint32.js`);
const { OcaUint64 } = await import(`${SRC}/OCP1/OcaUint64.js`);
const { OcaFloat32 } = await import(`${SRC}/OCP1/OcaFloat32.js`);
const { OcaFloat64 } = await import(`${SRC}/OCP1/OcaFloat64.js`);
const { OcaString } = await import(`${SRC}/OCP1/OcaString.js`);
const { OcaBlob } = await import(`${SRC}/OCP1/OcaBlob.js`);
const { OcaLongBlob } = await import(`${SRC}/OCP1/OcaLongBlob.js`);
const { OcaBlobFixedLen } = await import(`${SRC}/OCP1/OcaBlobFixedLen.js`);
const { OcaBitstring } = await import(`${SRC}/OCP1/OcaBitstring.js`);
const { OcaBitSet16 } = await import(`${SRC}/OCP1/OcaBitSet16.js`);
const { OcaList } = await import(`${SRC}/OCP1/OcaList.js`);
const { OcaList32 } = await import(`${SRC}/OCP1/OcaList32.js`);
const { OcaMap } = await import(`${SRC}/OCP1/OcaMap.js`);
const { OcaMultiMap } = await import(`${SRC}/OCP1/OcaMultiMap.js`);
const { String16 } = await import(`${SRC}/OCP1/String16.js`);
const { Struct } = await import(`${SRC}/OCP1/Struct.js`);
const { OcaEvent } = await import(`${SRC}/OCP1/OcaEvent.js`);
const { OcaEventID } = await import(`${SRC}/OCP1/OcaEventID.js`);
const { OcaMethodID } = await import(`${SRC}/OCP1/OcaMethodID.js`);
const { OcaPropertyID } = await import(`${SRC}/OCP1/OcaPropertyID.js`);
const { OcaClassIdentification } = await import(
  `${SRC}/OCP1/OcaClassIdentification.js`
);
const { OcaObjectIdentification } = await import(
  `${SRC}/OCP1/OcaObjectIdentification.js`
);

/** Encode one value of one OCP.1 type into a Uint8Array. */
function enc(Type, value) {
  const len = Type.encodedLength(value);
  const buf = new ArrayBuffer(len);
  const dv = new DataView(buf);
  const end = Type.encodeTo(dv, 0, value);
  if (end !== len) throw new Error(`length mismatch: ${end} != ${len}`);
  return new Uint8Array(buf);
}

/** Concatenate Uint8Arrays. */
function cat(...parts) {
  const total = parts.reduce((n, p) => n + p.length, 0);
  const out = new Uint8Array(total);
  let pos = 0;
  for (const p of parts) {
    out.set(p, pos);
    pos += p.length;
  }
  return out;
}

const vectors = [];
function vec(name, comment, bytes) {
  vectors.push({ name, comment, bytes: new Uint8Array(bytes) });
}

// ---------------------------------------------------------------- base types
vec('BOOL_TRUE', 'OcaBoolean true', enc(OcaBoolean, true));
vec('BOOL_FALSE', 'OcaBoolean false', enc(OcaBoolean, false));
vec('INT8_MIN', 'OcaInt8 -128', enc(OcaInt8, -128));
vec('INT16_NEG', 'OcaInt16 -12345', enc(OcaInt16, -12345));
vec('INT32_NEG', 'OcaInt32 -2000000000', enc(OcaInt32, -2000000000));
vec('INT64_NEG', 'OcaInt64 -9007199254740991', enc(OcaInt64, -9007199254740991));
vec('UINT8_MAX', 'OcaUint8 255', enc(OcaUint8, 255));
vec('UINT16_MAX', 'OcaUint16 65535', enc(OcaUint16, 65535));
vec('UINT32_VAL', 'OcaUint32 0x11223344 - asymmetric, so a little-endian encoder fails', enc(OcaUint32, 0x11223344));
vec('UINT64_VAL', 'OcaUint64 1311768467463790320', enc(OcaUint64, 1311768467463790320n));
vec('FLOAT32_NEG18_625', 'OcaFloat32 -18.625', enc(OcaFloat32, -18.625));
vec('FLOAT32_NEG6', 'OcaFloat32 -6.0', enc(OcaFloat32, -6.0));
vec('FLOAT64_PI', 'OcaFloat64 3.141592653589793', enc(OcaFloat64, 3.141592653589793));

vec('STRING_EMPTY', 'OcaString ""', enc(OcaString, ''));
vec('STRING_RETRIES', 'OcaString "Retries"', enc(OcaString, 'Retries'));
vec('STRING_UNICODE', 'OcaString "Ünïcödé" — 7 codepoints, 11 UTF-8 bytes', enc(OcaString, 'Ünïcödé'));
vec('STRING_EMOJI', 'OcaString "\\u{1F50A}" — 1 codepoint, 4 UTF-8 bytes', enc(OcaString, '\u{1F50A}'));
vec('STRING_MIXED', 'OcaString "Gain \\u{1F50A} Ü" — 8 codepoints, 12 UTF-8 bytes', enc(OcaString, 'Gain \u{1F50A} Ü'));
vec('STRING_CJK', 'OcaString "音量" — 2 codepoints, 6 UTF-8 bytes', enc(OcaString, '音量'));

vec('BLOB_EMPTY', 'OcaBlob []', enc(OcaBlob, new Uint8Array([])));
vec('BLOB_3', 'OcaBlob [1,2,3]', enc(OcaBlob, new Uint8Array([1, 2, 3])));
vec('LONGBLOB_3', 'OcaLongBlob [1,2,3]', enc(OcaLongBlob, new Uint8Array([1, 2, 3])));
vec('BLOBFIXED_4', 'OcaBlobFixedLen(4) [0xde,0xad,0xbe,0xef] — no length prefix', enc(OcaBlobFixedLen(4), new Uint8Array([0xde, 0xad, 0xbe, 0xef])));

vec('BITSTRING_EMPTY', 'OcaBitstring [] — 0 bits', enc(OcaBitstring, []));
vec('BITSTRING_3', 'OcaBitstring [true,false,true] — MSB-first in one byte', enc(OcaBitstring, [true, false, true]));
vec('BITSTRING_9', 'OcaBitstring 9 bits: bit 0 and bit 8 set', enc(OcaBitstring, [true, false, false, false, false, false, false, false, true]));
vec('BITSET16', 'OcaBitSet16 0x8001', enc(OcaBitSet16, 0x8001));

vec('LIST_U16_EMPTY', 'OcaList<OcaUint16> []', enc(OcaList(OcaUint16), []));
vec('LIST_U16_3', 'OcaList<OcaUint16> [1,2,3]', enc(OcaList(OcaUint16), [1, 2, 3]));
vec('LIST_U32_LARGE', 'OcaList<OcaUint32> 0..=299', enc(OcaList(OcaUint32), Array.from({ length: 300 }, (_, i) => i)));
vec('LIST_STRING', 'OcaList<OcaString> ["a","Ünïcödé",""] — variable-length elements', enc(OcaList(OcaString), ['a', 'Ünïcödé', '']));
vec('LIST32_U16_3', 'OcaList32<OcaUint16> [1,2,3] — u32 count prefix', enc(OcaList32(OcaUint16), [1, 2, 3]));
vec('LIST_NESTED', 'OcaList<OcaList<OcaUint16>> [[1],[],[2,3]]', enc(OcaList(OcaList(OcaUint16)), [[1], [], [2, 3]]));

vec('MAP_U16_U32', 'OcaMap<OcaUint16,OcaUint32> {1:10, 2:20}', enc(OcaMap(OcaUint16, OcaUint32), new Map([[1, 10], [2, 20]])));
vec('MAP_EMPTY', 'OcaMap<OcaUint16,OcaUint32> {}', enc(OcaMap(OcaUint16, OcaUint32), new Map()));
vec('MULTIMAP_U16_U32', 'OcaMultiMap<OcaUint16,OcaUint32> {1:{10,11}, 2:{20}} — count is total pairs', enc(OcaMultiMap(OcaUint16, OcaUint32), new Map([[1, new Set([10, 11])], [2, new Set([20])]])));
vec('MAP_STRING_KEY', 'OcaMap<OcaString,OcaUint16> {"a":1,"Ü":2}', enc(OcaMap(OcaString, OcaUint16), new Map([['a', 1], ['Ü', 2]])));

// AES70.js carries an OcaClassID as a JS string, one char per class-tree level.
const CLASSID_OCABLOCK = String.fromCharCode(1, 3, 1);
const CLASSID_OCASWITCH = String.fromCharCode(1, 1, 1, 4);
const CLASSID_OCAMUTE = String.fromCharCode(1, 1, 1, 5);
vec('STRING16_OCABLOCK', 'String16 - the OcaBlock ClassID 1.3.1', enc(String16, CLASSID_OCABLOCK));
vec('STRING16_OCASWITCH', 'String16 - the OcaSwitch ClassID 1.1.1.4', enc(String16, CLASSID_OCASWITCH));

vec('METHODID_3_5', 'OcaMethodID 3.5 (GetActionObjects)', enc(OcaMethodID, { DefLevel: 3, MethodIndex: 5 }));
vec('EVENTID_1_1', 'OcaEventID 1.1 (PropertyChanged)', enc(OcaEventID, { DefLevel: 1, EventIndex: 1 }));
vec('PROPERTYID_4_1', 'OcaPropertyID 4.1 (OcaGain.Gain)', enc(OcaPropertyID, { DefLevel: 4, PropertyIndex: 1 }));
vec('EVENT_10001_1_1', 'OcaEvent {EmitterONo:10001, EventID:1.1} — 8 bytes', enc(OcaEvent, { EmitterONo: 10001, EventID: { DefLevel: 1, EventIndex: 1 } }));

vec(
  'CLASSIDENTIFICATION_OCABLOCK',
  'OcaClassIdentification {ClassID:1.3.1, ClassVersion:3} — nested struct',
  enc(OcaClassIdentification, {
    ClassID: CLASSID_OCABLOCK,
    ClassVersion: 3,
  })
);
vec(
  'OBJECTIDENTIFICATION_4096',
  'OcaObjectIdentification {ONo:4096, ClassIdentification:{1.1.1.4, v2}} — nested struct',
  enc(OcaObjectIdentification, {
    ONo: 4096,
    ClassIdentification: {
      ClassID: CLASSID_OCASWITCH,
      ClassVersion: 2,
    },
  })
);

// Synthetic counter with distinct values and an empty notifier list.
const OcaCounter = Struct({
  ID: OcaUint16,
  Value: OcaUint64,
  InitialValue: OcaUint64,
  Role: OcaString,
  Notifiers: OcaList(OcaUint32),
});
vec(
  'OCACOUNTER_RETRIES',
  'OcaCounter {ID:11, Value:257, InitialValue:23, Role:"Retries", Notifiers:[]} — 29 bytes',
  enc(OcaCounter, {
    ID: 11,
    Value: 257n,
    InitialValue: 23n,
    Role: 'Retries',
    Notifiers: [],
  })
);

// OcaPropertyChangedEventData: PropertyID | value | ChangeType, no length prefix.
const PROP_CHANGED_GAIN = cat(
  enc(OcaPropertyID, { DefLevel: 4, PropertyIndex: 1 }),
  enc(OcaFloat32, -6.0),
  enc(OcaUint8, 1)
);
vec(
  'PROPERTYCHANGED_GAIN',
  'OcaPropertyChangedEventData {PropertyID:4.1, Value:-6.0f32, ChangeType:1} — no length prefix',
  PROP_CHANGED_GAIN
);

// ----------------------------------------------------------------- full PDUs
function pdu(name, comment, msgs) {
  vec(name, comment, new Uint8Array(encodeMessage(msgs)));
}

pdu('PDU_KEEPALIVE_1S', 'KeepAlive 1000 ms -> u16 seconds form, PduSize 11', new KeepAlive(1000));
pdu('PDU_KEEPALIVE_1500MS', 'KeepAlive 1500 ms -> u32 milliseconds form, PduSize 13', new KeepAlive(1500));
pdu('PDU_KEEPALIVE_0', 'KeepAlive 0 -> u16 seconds form', new KeepAlive(0));
pdu('PDU_KEEPALIVE_60S', 'KeepAlive 60000 ms -> u16 seconds form', new KeepAlive(60000));

pdu(
  'PDU_CMD_NO_PARAMS',
  'Ocp1Cmd (type 0): handle 0, ONo 100, method 3.5, no parameters',
  Object.assign(new Command(100, 3, 5, 0, null), { handle: 0 })
);
pdu(
  'PDU_CMDRRQ_NO_PARAMS',
  'Ocp1CmdRrq (type 1): handle 1, ONo 100, method 3.5 (GetActionObjects), no parameters',
  Object.assign(new CommandRrq(100, 3, 5, 0, null), { handle: 1 })
);
pdu(
  'PDU_CMDRRQ_MIXED_PARAMS',
  'Ocp1CmdRrq: handle 0x2a, ONo 4096, method 4.2, 4 params — f32 -6.0, OcaString "Ünïcödé", u16 7, bool true',
  Object.assign(
    new CommandRrq(
      4096,
      4,
      2,
      4,
      cat(
        enc(OcaFloat32, -6.0),
        enc(OcaString, 'Ünïcödé'),
        enc(OcaUint16, 7),
        enc(OcaBoolean, true)
      ).buffer
    ),
    { handle: 0x2a }
  )
);
pdu(
  'PDU_CMDRRQ_LIST_PARAM',
  'Ocp1CmdRrq: handle 3, ONo 4, method 3.8 (AddSubscription2), params = ONo 100, OcaEvent 100/1.1, delivery mode 1',
  Object.assign(
    new CommandRrq(
      4,
      3,
      8,
      3,
      cat(
        enc(OcaUint32, 100),
        enc(OcaEvent, { EmitterONo: 100, EventID: { DefLevel: 1, EventIndex: 1 } }),
        enc(OcaUint8, 1)
      ).buffer
    ),
    { handle: 3 }
  )
);
pdu(
  'PDU_CMD_BATCH_2',
  'Two CommandRrq in one PDU, MessageCount 2 — the Explorer batches like this',
  [
    Object.assign(new CommandRrq(4, 3, 8, 0, null), { handle: 0 }),
    Object.assign(new CommandRrq(100, 3, 5, 0, null), { handle: 1 }),
  ]
);
pdu(
  'PDU_CMD_BATCH_21',
  'Twenty-one CommandRrq in one PDU — the largest batch observed on the wire',
  Array.from({ length: 21 }, (_, i) =>
    Object.assign(new CommandRrq(1, 3, i + 1, 0, null), { handle: 25 + i })
  )
);

for (const [name, code] of [
  ['OK', 0],
  ['PROTOCOLVERSIONERROR', 1],
  ['DEVICEERROR', 2],
  ['LOCKED', 3],
  ['BADFORMAT', 4],
  ['BADONO', 5],
  ['PARAMETERERROR', 6],
  ['PARAMETEROUTOFRANGE', 7],
  ['NOTIMPLEMENTED', 8],
  ['INVALIDREQUEST', 9],
  ['PROCESSINGFAILED', 10],
  ['BADMETHOD', 11],
  ['PARTIALLYSUCCEEDED', 12],
  ['TIMEOUT', 13],
  ['BUFFEROVERFLOW', 14],
  ['PERMISSIONDENIED', 15],
  ['OUTOFMEMORY', 16],
  ['BUSY', 17],
]) {
  pdu(
    `PDU_RSP_${name}`,
    `Ocp1Rsp: handle 7, status ${code} (${name}), no parameters`,
    new Response(7, code, 0, null)
  );
}

pdu(
  'PDU_RSP_STRING_PARAM',
  'Ocp1Rsp: handle 2, OK, 1 param = OcaString "Gain" (a GetRole answer)',
  new Response(2, 0, 1, enc(OcaString, 'Gain').buffer)
);
pdu(
  'PDU_RSP_UNICODE_ROLE',
  'Ocp1Rsp: handle 2, OK, 1 param = OcaString "Ünïcödé"',
  new Response(2, 0, 1, enc(OcaString, 'Ünïcödé').buffer)
);
pdu(
  'PDU_RSP_THREE_FLOATS',
  'Ocp1Rsp: handle 4, OK, 3 params = f32 -6.0, -100.0, 12.0 (a GetGain answer)',
  new Response(
    4,
    0,
    3,
    cat(enc(OcaFloat32, -6.0), enc(OcaFloat32, -100.0), enc(OcaFloat32, 12.0))
      .buffer
  )
);
pdu(
  'PDU_RSP_OBJECT_LIST',
  'Ocp1Rsp: handle 1, OK, 1 param = OcaList<OcaObjectIdentification> with 2 members (a GetActionObjects answer)',
  new Response(
    1,
    0,
    1,
    enc(OcaList(OcaObjectIdentification), [
      {
        ONo: 4096,
        ClassIdentification: {
          ClassID: CLASSID_OCASWITCH,
          ClassVersion: 2,
        },
      },
      {
        ONo: 4097,
        ClassIdentification: {
          ClassID: CLASSID_OCAMUTE,
          ClassVersion: 2,
        },
      },
    ]).buffer
  )
);
pdu(
  'PDU_RSP_EMPTY_LIST',
  'Ocp1Rsp: handle 1, OK, 1 param = empty OcaList — a bare 0x0000, not omitted',
  new Response(1, 0, 1, enc(OcaList(OcaObjectIdentification), []).buffer)
);
pdu(
  'PDU_RSP_BATCH_3',
  'Three Ocp1Rsp in one PDU, MessageCount 3',
  [
    new Response(0, 0, 0, null),
    new Response(1, 5, 0, null),
    new Response(2, 8, 0, null),
  ]
);

pdu(
  'PDU_NTF2_PROPERTYCHANGED',
  'Ocp1Ntf2: emitter 4096, event 1.1, Event, data = PropertyChanged(4.1, -6.0f32, CurrentChanged)',
  new Notification2(
    { EmitterONo: 4096, EventID: { DefLevel: 1, EventIndex: 1 } },
    false,
    PROP_CHANGED_GAIN.buffer
  )
);
pdu(
  'PDU_NTF2_STRING_PROPERTY',
  'Ocp1Ntf2: emitter 4096, event 1.1, Event, data = PropertyChanged(1.5, OcaString "Ünïcödé", CurrentChanged)',
  new Notification2(
    { EmitterONo: 4096, EventID: { DefLevel: 1, EventIndex: 1 } },
    false,
    cat(
      enc(OcaPropertyID, { DefLevel: 1, PropertyIndex: 5 }),
      enc(OcaString, 'Ünïcödé'),
      enc(OcaUint8, 1)
    ).buffer
  )
);
pdu(
  'PDU_NTF2_NO_DATA',
  'Ocp1Ntf2: emitter 100, event 3.1, Event, no data — NotificationSize is the bare 13',
  new Notification2(
    { EmitterONo: 100, EventID: { DefLevel: 3, EventIndex: 1 } },
    false,
    null
  )
);
pdu(
  'PDU_NTF2_EXCEPTION',
  'Ocp1Ntf2: emitter 4096, event 1.1, Exception, data = {type 1 CancelledByDevice, TryAgain true, blob [0xaa]}',
  new Notification2(
    { EmitterONo: 4096, EventID: { DefLevel: 1, EventIndex: 1 } },
    true,
    cat(
      enc(OcaUint8, 1),
      enc(OcaBoolean, true),
      enc(OcaBlob, new Uint8Array([0xaa]))
    ).buffer
  )
);
pdu(
  'PDU_NTF2_BATCH_2',
  'Two Ocp1Ntf2 in one PDU, MessageCount 2',
  [
    new Notification2(
      { EmitterONo: 4096, EventID: { DefLevel: 1, EventIndex: 1 } },
      false,
      PROP_CHANGED_GAIN.buffer
    ),
    new Notification2(
      { EmitterONo: 4097, EventID: { DefLevel: 1, EventIndex: 1 } },
      false,
      PROP_CHANGED_GAIN.buffer
    ),
  ]
);

pdu(
  'PDU_NTF1_DEPRECATED',
  'Ocp1Ntf1 (type 2, DEPRECATED): target 5000, callback 1.1, ParameterCount 2, context [0xc0,0xff,0xee], emitter 4096, event 1.1, params = PropertyChanged(4.1, -6.0f32, 1)',
  new Notification(
    5000,
    1,
    1,
    new Uint8Array([0xc0, 0xff, 0xee]).buffer,
    { EmitterONo: 4096, EventID: { DefLevel: 1, EventIndex: 1 } },
    2,
    PROP_CHANGED_GAIN.buffer
  )
);

// ------------------------------------------------------------------- emit .rs
const out = [];
out.push('// @generated by tools/gen_ocp1_vectors.mjs — DO NOT EDIT BY HAND.');
out.push('//');
out.push('// Golden OCP.1 vectors produced by running the reference implementation,');
out.push('// AES70.js (the library AES70 Explorer itself runs on), cloned at');
out.push('// `.reference/AES70.js`. Every byte string below is the literal output of');
out.push("// AES70.js's own encoders, not a hand-derivation from the standard.");
out.push('//');
out.push('// To regenerate:');
out.push('//');
out.push('//     node tools/gen_ocp1_vectors.mjs \\');
out.push('//       > crates/oca-codec/tests/fixtures/aes70js_vectors.rs');
out.push('//');
out.push('// The generator imports `.reference/AES70.js/src/OCP1/*` directly. AES70.js has');
out.push('// no runtime dependencies, so no npm install is needed; clone it with:');
out.push('//');
out.push('//     git clone https://github.com/DeutscheSoft/AES70.js .reference/AES70.js');
out.push('//     git -C .reference/AES70.js checkout bb92bb16decea3d2c5eb090d9c5e69e0d8d23338');
out.push('//');
out.push(`// AES70.js version: ${JSON.parse(await readFile(new URL('../package.json', `${SRC}/`), 'utf8')).version}`);
out.push(`// Node: ${process.version}`);
out.push('');
out.push('#![allow(dead_code)]');
out.push('');

for (const { name, comment, bytes } of vectors) {
  out.push(`/// ${comment}`);
  out.push(`pub const ${name}: &[u8] = &[`);
  const hex = Array.from(bytes, (b) => `0x${b.toString(16).padStart(2, '0')}`);
  for (let i = 0; i < hex.length; i += 12) {
    out.push('    ' + hex.slice(i, i + 12).join(', ') + ',');
  }
  out.push('];');
  out.push('');
}

out.push('/// Every vector above, as `(name, bytes)`, for table-driven tests.');
out.push('pub const ALL: &[(&str, &[u8])] = &[');
for (const { name } of vectors) {
  out.push(`    ("${name}", ${name}),`);
}
out.push('];');
out.push('');
out.push('/// Just the complete PDUs, for the framing and robustness suites.');
out.push('pub const ALL_PDUS: &[(&str, &[u8])] = &[');
for (const { name } of vectors) {
  if (name.startsWith('PDU_')) out.push(`    ("${name}", ${name}),`);
}
out.push('];');

process.stdout.write(out.join('\n') + '\n');
process.stderr.write(`generated ${vectors.length} vectors\n`);
