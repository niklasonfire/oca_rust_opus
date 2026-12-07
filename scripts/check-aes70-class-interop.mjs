// SPDX-FileCopyrightText: 2026 Niklas (niklasonfire)
// SPDX-License-Identifier: GPL-2.0-only

// Run against the backed-values example with an installed stock aes70 package.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [packageDir, portText] = process.argv.slice(2);
const port = Number(portText);
if (!packageDir || !Number.isInteger(port) || port < 1 || port > 65535) {
  throw new Error('usage: node scripts/check-aes70-class-interop.mjs AES70_PACKAGE_DIR PORT');
}

const pkg = JSON.parse(readFileSync(resolve(packageDir, 'package.json'), 'utf8'));
assert.equal(pkg.name, 'aes70');
assert.equal(pkg.version, '2.0.23');
const { RemoteControlClasses, RemoteDevice, TCPConnection, Types } =
  await import(pathToFileURL(resolve(packageDir, pkg.main)));
const classIds = Object.values(RemoteControlClasses).map(({ ClassID }) => ClassID);
assert.equal(new Set(classIds).size, classIds.length, 'stock registry should have unique IDs');

const connection = await TCPConnection.connect({ host: '127.0.0.1', port });
try {
  await connection.wait_for_keepalive(1);
  const device = new RemoteDevice(connection);
  const members = await device.Root.GetMembers();

  async function checkClass(ono, stockClass, expectedRole, expectedClassId) {
    const { ClassID, ClassName } = stockClass;
    const dotted = [...ClassID].map(level => level.charCodeAt(0)).join('.');
    assert.equal(dotted, expectedClassId, `${ClassName} controller ClassID`);

    const descriptor = members.find(member => member.ONo === ono);
    assert.ok(descriptor, `${ClassName} is missing from GetMembers`);
    assert.equal(descriptor.ClassIdentification.ClassID, ClassID, `${ClassName} advertised ID`);
    assert.equal(device.find_class_by_id(descriptor.ClassIdentification), stockClass);
    const object = device.resolve_object(descriptor);
    assert.equal(object.constructor, stockClass);
    const identification = await object.GetClassIdentification();
    assert.equal(identification.ClassID, ClassID);
    assert.equal(identification.ClassVersion, stockClass.ClassVersion);
    assert.equal(await object.GetRole(), expectedRole);
    assert.equal(await object.GetOwner(), device.Root.ObjectNumber);
    assert.equal(await object.GetEnabled(), true);
    return object;
  }

  // ClassIDs from the AES70-2 control-class definitions.
  // https://docs.deuso.de/AES70-OCC/Control%20Classes.html
  const frequency = await checkClass(
    4097, RemoteControlClasses.OcaFrequencyActuator, 'Filter Frequency', '1.1.1.8',
  );
  assert.deepEqual([...await frequency.GetFrequency()], [1000, 20, 20000]);
  await frequency.SetFrequency(1234);
  assert.deepEqual([...await frequency.GetFrequency()], [1234, 20, 20000]);

  const text = await checkClass(
    4101, RemoteControlClasses.OcaStringSensor, 'Display Text', '1.1.2.1.12',
  );
  assert.equal(await text.GetReading(), 'Grün 🎛');
  assert.equal(await text.GetString(), 'Grün 🎛');
  assert.equal(await text.GetMaxLen(), 12);
  await text.SetMaxLen(10);
  assert.equal(await text.GetMaxLen(), 10);
  assert.equal((await text.GetReadingState()).valueOf(), Types.OcaSensorReadingState.Valid.valueOf());

  console.log('Stock AES70.js 2.0.23 resolved both classes and called their own and inherited methods.');
} finally {
  await connection.close();
}
