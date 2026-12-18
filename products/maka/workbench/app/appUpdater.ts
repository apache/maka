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

import { host as shell, openUrl, platform, signal } from 'nsh';
import { createAppUpdaterWithSignal, type UpdaterBridge } from './appUpdaterCore';

export * from './appUpdaterCore';

export function createAppUpdater(bridge: UpdaterBridge, supported: boolean) {
  return createAppUpdaterWithSignal(bridge, supported, signal);
}

// Independent UI bundles share the window updater state without per-bundle init().
const APP_UPDATER_KEY = Symbol.for('maka.appUpdater');
const shared = globalThis as {
  [APP_UPDATER_KEY]?: ReturnType<typeof createAppUpdater>;
};

export const appUpdater = (shared[APP_UPDATER_KEY] ??= createAppUpdater(
  {
    call: (method, payload) => shell.call(method, payload ?? {}),
    on: (event, listener) => shell.on(event, listener),
    openUrl: (url) => openUrl(url),
  },
  platform.idiom !== 'terminal' && platform.os !== 'web',
));
