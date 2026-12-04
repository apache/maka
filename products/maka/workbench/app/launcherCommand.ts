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

// Subscribe before querying: a newer transition (or blur) wins over a late reply.
export function watchLauncherCommand(
  shell: Pick<typeof host, 'call' | 'on'>,
  set: (held: boolean) => void,
) {
  let awaitingInitial = true;
  const off = shell.on('quickLauncher.commandChanged', (held: boolean) => {
    awaitingInitial = false;
    set(held);
  });
  void shell
    .call<boolean>('quickLauncher.commandHeld', {})
    .then((held) => {
      if (awaitingInitial) set(held);
    })
    .catch(() => {});
  return () => {
    awaitingInitial = false;
    off();
  };
}
