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

import { contracts } from './contracts.js';
import { pickContract } from './contract-subset.js';
import type { DecisionsApiStatus } from './generated/runtime.js';

/** Optional read-only import descriptor for plugins that only probe Decision Model availability. */
export const decisionsApiStatusImport = {
  contract: /*#__PURE__*/ pickContract(contracts.workspaceDecisionsApi, ['status']),
  cardinality: { kind: 'optional' as const },
} as const;

/** Optional runtime import descriptor for plugins that probe and evaluate with a Decision Model. */
export const decisionsApiImport = {
  contract: /*#__PURE__*/ pickContract(contracts.workspaceDecisionsApi, ['status', 'evaluate']),
  cardinality: { kind: 'optional' as const },
} as const;

/**
 * Probe whether a Decision Model is bound, enabled, and configured without
 * exposing endpoint URLs or credentials. Never throws on absent bindings.
 */
export async function probeDecisionModel(
  queryStatus: () => Promise<DecisionsApiStatus>,
): Promise<DecisionsApiStatus> {
  try {
    const status = await queryStatus();
    return status.available
      ? { available: true, ...(status.protocol ? { protocol: status.protocol } : {}) }
      : { available: false };
  } catch {
    return { available: false };
  }
}
