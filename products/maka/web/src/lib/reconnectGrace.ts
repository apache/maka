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

import type { HostOfflineError } from './webRpc';

/** Hard upper bound (4.2s) from initial transient disconnect before downgrading to read-only Mirror. */
export const RECONNECT_GRACE_MS = 4200;

/** Retry backoff steps attempted within RECONNECT_GRACE_MS. */
export const RECONNECT_DELAYS_MS: readonly number[] = [800, 1400, 2000];

export type DisconnectDecision =
  | { kind: 'reconnect'; delayMs: number; nextAttempt: number }
  | { kind: 'downgrade'; code: HostOfflineError['code'] };

export function decideReconnectAction(
  code: HostOfflineError['code'],
  attempt: number,
  elapsedMs = 0,
  delays: readonly number[] = RECONNECT_DELAYS_MS,
  graceMs: number = RECONNECT_GRACE_MS,
): DisconnectDecision {
  if (code === 'host_revoked' || code === 'host_offline') {
    return { kind: 'downgrade', code };
  }
  const remaining = graceMs - elapsedMs;
  if (remaining <= 0) {
    return { kind: 'downgrade', code };
  }
  if (attempt >= 0 && attempt < delays.length) {
    return {
      kind: 'reconnect',
      delayMs: Math.min(delays[attempt]!, remaining),
      nextAttempt: attempt + 1,
    };
  }
  return { kind: 'downgrade', code };
}
