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

import { host as shell, platform, signal } from 'nsh';
import { appUpdater } from './appUpdater';
import {
  createDesktopQuitStateWithSignal,
  isExpectedDisconnect as isExpectedDisconnectState,
  isUnexpectedDisconnect as isUnexpectedDisconnectState,
} from './expectedDisconnectCore';

export * from './expectedDisconnectCore';

export const desktopQuit = createDesktopQuitStateWithSignal(
  {
    on: (event, listener) => shell.on(event, listener),
    call: (method, payload) => shell.call(method, payload ?? {}),
  },
  platform.idiom !== 'terminal' && platform.os !== 'web',
  signal,
);

// Read both signals unconditionally so reactive effects re-run if updater
// status rolls back from 'installing' after a failed update attempt.
export function isExpectedDisconnect(): boolean {
  const updaterStatus = appUpdater.snapshot()?.status;
  const willQuit = desktopQuit.willQuit();
  return isExpectedDisconnectState({ updaterStatus, willQuit });
}

export function isUnexpectedDisconnect(error: unknown | null | undefined): boolean {
  const updaterStatus = appUpdater.snapshot()?.status;
  const willQuit = desktopQuit.willQuit();
  return isUnexpectedDisconnectState(error, { updaterStatus, willQuit });
}
