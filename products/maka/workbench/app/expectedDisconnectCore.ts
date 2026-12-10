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

import type { SignalBox, UpdateStatus } from './appUpdaterCore';

export const DESKTOP_WILL_QUIT_EVENT = 'desktop.willQuit';

export type ExpectedDisconnectState = {
  updaterStatus?: UpdateStatus | null;
  willQuit: boolean;
};

export function isExpectedDisconnect(state: ExpectedDisconnectState): boolean {
  return state.willQuit || state.updaterStatus === 'installing';
}

export function isUnexpectedDisconnect(
  error: unknown | null | undefined,
  state: ExpectedDisconnectState,
): boolean {
  return error != null && !isExpectedDisconnect(state);
}

export type DesktopQuitBridge = {
  on: (event: string, listener: (payload: unknown) => void) => () => void;
  call?: (method: string, payload?: unknown) => Promise<unknown>;
};

export function createDesktopQuitStateWithSignal(
  bridge: DesktopQuitBridge,
  supported: boolean,
  createSignal: <T>(initial: T) => SignalBox<T>,
) {
  const willQuit = createSignal(false);

  const setWillQuit = (next: boolean) => {
    if (willQuit() !== next) willQuit.set(next);
  };

  // NSH ties host.on() cleanup to the active reactive owner, so each mounted
  // owner registers its own subscription rather than sharing a one-shot flag.
  const init = () => {
    if (!supported) return () => {};
    return bridge.on(DESKTOP_WILL_QUIT_EVENT, (payload) => {
      setWillQuit(payload !== false);
    });
  };

  // Do not optimistically latch willQuit: desktop-shell is the sole authority
  // via desktop.willQuit, and a rejected desktop.quit RPC resets it so dev
  // hosts without a quit handler never silence future real disconnects.
  const requestQuit = async () => {
    if (!bridge.call) return;
    try {
      await bridge.call('desktop.quit');
    } catch {
      setWillQuit(false);
    }
  };

  return {
    supported,
    willQuit,
    init,
    requestQuit,
  };
}
