/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import assert from 'node:assert/strict';
import test from 'node:test';
import './settingsTestHost.mjs';

const { canPickHostFile, canPickHostFolder, pickHostFile, pickHostFolder } = await import(
  '../app/hostPathPicker.ts'
);

const nativeHost = globalThis.__makaTestNsh.host;
const desktop = globalThis.__makaTestDesktop;

function setIdiom(idiom) {
  globalThis.__makaTestNsh.platform.idiom = idiom;
}

test('desktop local hosts can pick folders and files', async () => {
  setIdiom('desktop');
  const host = { localFolderPicker: true, wslDistro: null };
  assert.equal(canPickHostFolder(host), true);
  assert.equal(canPickHostFile(host), true);

  let call;
  nativeHost.call = async (...args) => {
    call = args;
    return '/tmp/chosen';
  };
  assert.equal(await pickHostFolder(host), '/tmp/chosen');
  assert.deepEqual(call, ['workspace.chooseFolder', {}, { timeout: 0 }]);

  let openArgs;
  desktop.FileDialog.openFile = async (options) => {
    openArgs = options;
    return '/tmp/cert.pem';
  };
  const filters = [{ name: 'PEM', extensions: ['pem'] }];
  assert.equal(await pickHostFile(host, filters), '/tmp/cert.pem');
  assert.deepEqual(openArgs, { filters });
});

test('terminal and remote hosts hide native host pickers', async () => {
  const host = { localFolderPicker: true, wslDistro: null };
  try {
    setIdiom('terminal');
    assert.equal(canPickHostFolder(host), false);
    assert.equal(canPickHostFile(host), false);
    assert.equal(await pickHostFolder(host), null);
    assert.equal(await pickHostFile(host, []), null);
  } finally {
    setIdiom('desktop');
  }
  for (const remote of [
    { localFolderPicker: false, wslDistro: null },
    { localFolderPicker: false, wslDistro: 'Ubuntu' },
  ]) {
    assert.equal(canPickHostFolder(remote), false);
    assert.equal(canPickHostFile(remote), false);
  }
});

test('WSL keeps folder picking translated and hides native file picking', async () => {
  setIdiom('desktop');
  const host = { localFolderPicker: true, wslDistro: 'Ubuntu' };
  assert.equal(canPickHostFolder(host), true);
  assert.equal(canPickHostFile(host), false);

  let call;
  nativeHost.call = async (...args) => {
    call = args;
    return String.raw`\\wsl$\Ubuntu\home\ada\skills`;
  };
  assert.equal(await pickHostFolder(host), String.raw`\\wsl$\Ubuntu\home\ada\skills`);
  assert.deepEqual(call, ['workspace.chooseFolder', { wslDistro: 'Ubuntu' }, { timeout: 0 }]);
  assert.equal(await pickHostFile(host, []), null);
});
