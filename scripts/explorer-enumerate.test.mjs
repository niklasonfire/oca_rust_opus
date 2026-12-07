// SPDX-FileCopyrightText: 2026 Niklas (niklasonfire)
// SPDX-License-Identifier: GPL-2.0-only

import assert from 'node:assert/strict';
import test from 'node:test';
import { enumerateProperties } from './explorer-enumerate.mjs';

const classes = {
  OcaRoot: { parent: null, properties: [{ name: 'Role', getter: 'GetRole' }] },
  OcaBlock: {
    parent: 'OcaRoot',
    properties: [
      { name: 'NoAccessor', getter: null },
      { name: 'SignalPaths', getter: 'GetSignalPaths' },
    ],
  },
  OcaWorker: {
    parent: 'OcaRoot',
    properties: [{ name: 'Ports', getter: 'GetPorts' }],
  },
  OcaGain: { parent: 'OcaWorker', properties: [] },
};

test('reads inherited and aliased properties and counts unimplemented getters by method', async () => {
  const block = {
    ClassName: 'OcaBlock',
    ObjectNumber: 100,
    GetRole() {
      assert.equal(this, block);
      return '';
    },
    GetSignalPaths() {
      throw Object.assign(new Error('unsupported'), {
        name: 'aes70.RemoteError',
        status: { valueOf: () => 8 },
      });
    },
  };
  const errors = [];
  const loggedStatus = {
    ...block,
    GetRole() { return ''; },
    GetSignalPaths() {
      throw Object.assign(new Error('unsupported'), { name: 'aes70.RemoteError', status: 'NotImplemented' });
    },
  };
  const gain = {
    ...loggedStatus,
    ClassName: 'OcaGain',
    GetPorts: loggedStatus.GetSignalPaths,
  };
  const report = await enumerateProperties([block, loggedStatus, gain], classes, error => errors.push(error));
  assert.deepEqual(report, {
    reads: 3,
    failures: 0,
    notImplemented: {
      'known-gap': { 'OcaWorker.GetPorts': 1 },
      optional: { 'OcaBlock.GetSignalPaths': 2 },
    },
  });
  assert.deepEqual(errors, []);
});

const noExceptions = { 'known-gap': {}, optional: {} };

test('rejects NotImplemented for unlisted getters, even when another class has an exception', async () => {
  const OcaSwitch = {
    parent: 'OcaRoot',
    properties: [{ name: 'Ports', getter: 'GetPorts' }],
  };
  function unavailable() {
    throw Object.assign(new Error('unsupported'), { name: 'aes70.RemoteError', status: 8 });
  }
  const object = { ClassName: 'OcaSwitch', ObjectNumber: 4096, GetPorts: unavailable, GetRole: unavailable };
  const errors = [];
  const report = await enumerateProperties([object], { ...classes, OcaSwitch }, error => errors.push(error));
  assert.deepEqual(report, { reads: 0, failures: 2, notImplemented: noExceptions });
  assert.match(errors[0], /4096 OcaSwitch.GetPorts/);
  assert.match(errors[1], /4096 OcaRoot.GetRole/);
});

test('reports an unknown parent', async () => {
  const errors = [];
  const object = { ClassName: 'OcaGain', ObjectNumber: 4096 };
  const broken = { ...classes, OcaGain: { parent: 'MissingClass', properties: [] } };
  const report = await enumerateProperties([object], broken, error => errors.push(error));
  assert.deepEqual(report, { reads: 0, failures: 1, notImplemented: noExceptions });
  assert.match(errors[0], /4096.*MissingClass/);
});

test('fails on any other remote status or a local error', async () => {
  const remoteError = Object.assign(new Error('bad object'), { name: 'RemoteError', status: 4 });
  const localError = Object.assign(new Error('local'), { status: 8 });
  const objects = [remoteError, localError].map((error, index) => ({
    ClassName: 'OcaRoot',
    ObjectNumber: 4096 + index,
    GetRole() { throw error; },
  }));
  const errors = [];
  const report = await enumerateProperties(objects, classes, error => errors.push(error));
  assert.deepEqual(report, { reads: 0, failures: 2, notImplemented: noExceptions });
  assert.match(errors[0], /4096 OcaRoot.GetRole.*4/);
  assert.match(errors[1], /4097 OcaRoot.GetRole.*local/);
});

test('counts a missing declared getter as a failure', async () => {
  const object = { ClassName: 'OcaRoot', ObjectNumber: 4096 };
  const report = await enumerateProperties([object], classes, () => {});
  assert.deepEqual(report, { reads: 0, failures: 1, notImplemented: noExceptions });
});
