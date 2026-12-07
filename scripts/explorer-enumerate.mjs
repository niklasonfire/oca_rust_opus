// SPDX-FileCopyrightText: 2026 Niklas (niklasonfire)
// SPDX-License-Identifier: GPL-2.0-only

// AES70.js proxy of Explorer's enumeration, using the library in the pinned image.
import { existsSync, readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

// Declaring classes and exceptions from docs/dev/conformance-status.md.
const exceptions = new Map([
  ['OcaWorker.GetPorts', 'known-gap'],
  ['OcaDeviceManager.GetModelDescription', 'known-gap'],
  ['OcaWorker.GetPortClockMap', 'optional'],
  ['OcaBlock.GetSignalPaths', 'optional'],
  ['OcaBlock.GetONoMap', 'optional'],
  ['OcaBlock.GetMostRecentParamSetIdentifier', 'optional'],
  ['OcaBlock.GetGlobalType', 'optional'],
  ['OcaBlock.GetDatasetObjects', 'optional'],
]);

const emptyCounts = () => ({ 'known-gap': {}, optional: {} });

export async function enumerateProperties(objects, classes, onFailure) {
  let reads = 0;
  let failures = 0;
  const notImplemented = emptyCounts();
  async function read(object, owner, getter) {
    const member = `${owner}.${getter}`;
    try {
      if (typeof object[getter] !== 'function') throw new Error('getter missing on proxy');
      await object[getter]();
      reads++;
    } catch (error) {
      const label = exceptions.get(member);
      if (label && ['RemoteError', 'aes70.RemoteError'].includes(error?.name) &&
          (String(error.status) === 'NotImplemented' || error.status?.valueOf() === 8)) {
        const counts = notImplemented[label];
        counts[member] = (counts[member] ?? 0) + 1;
        return;
      }
      failures++;
      onFailure(`ONo ${object.ObjectNumber} ${member}: ${error?.name} ${error?.status ?? ''} ${error?.message ?? error}`);
    }
  }

  // The checked-in model records each proxy class's property descriptors and
  // resolved getter names, including aliases and inherited accessors.
  for (let offset = 0; offset < objects.length; offset += 16) {
    const pending = [];
    for (const object of objects.slice(offset, offset + 16)) {
      let owner = object.ClassName ?? object.constructor.ClassName;
      do {
        const definition = classes[owner];
        if (!Object.hasOwn(classes, owner)) {
          failures++;
          onFailure(`ONo ${object.ObjectNumber}: missing property list for ${owner}`);
          break;
        }
        for (const { getter } of definition.properties) {
          if (getter) pending.push(read(object, owner, getter));
        }
        owner = definition.parent;
      } while (owner !== null);
    }
    await Promise.all(pending);
  }
  return { reads, failures, notImplemented };
}

async function main() {
  const [host, portText, expectedText, devicePid] = process.argv.slice(2);
  const port = Number(portText);
  const expected = Number(expectedText);
  if (!host || !Number.isInteger(port) || port < 1 || port > 65535 ||
      !Number.isInteger(expected) || expected < 3) {
    throw new Error('usage: explorer-enumerate.mjs HOST PORT EXPECTED_OBJECTS [DEVICE_PID]');
  }

  const pinned = pathToFileURL('/opt/aes70js-testsuite/src/');
  const base = existsSync(new URL('index.js', pinned))
    ? pinned : new URL('../.reference/aes70js-testsuite/src/', import.meta.url);
  const classes = JSON.parse(readFileSync(new URL('../docs/spec/class-model.json', import.meta.url))).classes;
  const start = performance.now();
  let connection;
  let objects = [];
  let reads = 0;
  let failures = 0;
  let notImplemented = emptyCounts();
  try {
    const { RemoteDevice, TCPConnection: exportedTCP } = await import(new URL('index.js', base));
    const TCPConnection = exportedTCP ??
      (await import(new URL('controller/tcp_connection.js', base))).TCPConnection;
    connection = await TCPConnection.connect({ host, port });
    await connection.wait_for_keepalive(1);
    const device = new RemoteDevice(connection);
    const mandatory = [[1, device.DeviceManager], [4, device.SubscriptionManager], [100, device.Root]];
    for (const [ono, object] of mandatory) {
      if (object?.ObjectNumber !== ono) throw new Error(`missing mandatory ONo ${ono}`);
      await object.GetClassIdentification();
    }
    const roleMap = await device.get_role_map('/');
    objects = [...mandatory.map(([, object]) => object), ...roleMap.values()];
    if (objects.length !== expected ||
        new Set(objects.map(object => object.ObjectNumber)).size !== expected) {
      throw new Error(`expected ${expected} distinct objects, got ${objects.length}`);
    }

    let shown = 0;
    ({ reads, failures, notImplemented } = await enumerateProperties(objects, classes, detail => {
      if (shown++ < 12) console.error(detail);
    }));
  } catch (error) {
    failures++;
    console.error(error);
  } finally {
    try {
      await connection?.close();
    } catch (error) {
      failures++;
      console.error(error);
    }
  }

  const elapsed = Math.round(performance.now() - start);
  let peak = 'unavailable';
  if (/^\d+$/.test(devicePid ?? '')) {
    try {
      peak = readFileSync(`/proc/${devicePid}/status`, 'utf8').match(/^VmHWM:\s+(\d+)/m)?.[1] ?? peak;
    } catch (error) {
      if (error.code !== 'ENOENT' && error.code !== 'EACCES') throw error;
    }
  }
  const knownGaps = Object.values(notImplemented['known-gap']).reduce((sum, count) => sum + count, 0);
  const optional = Object.values(notImplemented.optional).reduce((sum, count) => sum + count, 0);
  const methods = Object.entries(notImplemented).flatMap(([label, counts]) =>
    Object.entries(counts).sort().map(([member, count]) => `${label}:${member}:${count}`)).join(',') || 'none';
  console.log(`enum-ms=${elapsed} objects=${objects.length} property-reads=${reads} not-implemented=${knownGaps + optional} known-gap=${knownGaps} optional=${optional} not-implemented-by-method=${methods} failures=${failures} peak-kib=${peak}`);
  if (failures) process.exitCode = 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  await main();
}
