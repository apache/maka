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

import type { host } from 'nsh';

export function supportsLauncherCommand(os: string) {
  return os === 'macos' || os === 'windows';
}

// Keep consuming host events while inactive; only a focused launcher owns hints.
export function watchLauncherCommand(
  shell: Pick<typeof host, 'call' | 'on'>,
  set: (held: boolean) => void,
  active = true,
) {
  let revision = 0;
  const snapshot = (at: number) => {
    void shell.call<boolean>('quickLauncher.commandHeld', {}).then(
      (held) => {
        if (at === revision) set(held);
      },
      () => {},
    );
  };
  const off = shell.on('quickLauncher.commandChanged', (held: boolean) => {
    revision++;
    if (active) set(held);
  });
  // Even an event delivered synchronously during subscription wins.
  if (active) snapshot(0);
  return {
    focus(next: boolean) {
      if (active === next) return;
      active = next;
      revision++;
      if (active) snapshot(revision);
      else set(false);
    },
    close() {
      revision++;
      off();
    },
  };
}
