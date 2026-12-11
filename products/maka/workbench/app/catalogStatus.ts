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

import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';

type CatalogStatus = Pick<
  AgentSession,
  | 'activity'
  | 'hasActiveChildren'
  | 'hasUnread'
  | 'tailMessageId'
  | 'lastReadMessageId'
  | 'lastRunTerminal'
>;

export function updateMountedCatalogStatus<T extends Partial<CatalogStatus>>(
  mounted: Map<string, T>,
  incoming: readonly (CatalogStatus & { id: string })[],
): boolean {
  let changed = false;
  for (const {
    id,
    activity,
    hasActiveChildren,
    hasUnread,
    tailMessageId,
    lastReadMessageId,
    lastRunTerminal,
  } of incoming) {
    const row = mounted.get(id);
    if (
      row &&
      (row.activity !== activity ||
        row.hasActiveChildren !== hasActiveChildren ||
        row.hasUnread !== hasUnread ||
        row.tailMessageId !== tailMessageId ||
        row.lastReadMessageId !== lastReadMessageId ||
        row.lastRunTerminal !== lastRunTerminal)
    ) {
      mounted.set(id, {
        ...row,
        activity,
        hasActiveChildren,
        hasUnread,
        tailMessageId,
        lastReadMessageId,
        lastRunTerminal,
      });
      changed = true;
    }
  }
  return changed;
}
