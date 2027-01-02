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

import type { AgentQueue } from '../../../../packages/plugin-sdk/src/index.js';
import { visibleQueuedEntries } from '../../../../products/maka/workbench/app/queueOrder.ts';

export type ComposerShelfSession = {
  sessionId: string;
  goal?: { view(): { current?: { dismissed?: boolean } | null } | null } | null;
  sends(): readonly unknown[];
  queue: { snapshot(): AgentQueue | null | undefined };
};

export type ComposerDetailsVisibility = {
  sessionId: string;
  read(): boolean;
};

export function composerHasShelf(input: {
  shelfStatusCount: number;
  session: ComposerShelfSession | null;
  detailsVisible: ComposerDetailsVisibility | null;
}): boolean {
  if (input.shelfStatusCount > 0) return true;
  const current = input.session;
  if (current === null) return false;
  if (input.detailsVisible?.sessionId === current.sessionId) {
    return input.detailsVisible.read();
  }
  const goal = current.goal?.view()?.current;
  if (goal && !goal.dismissed) return true;
  if (current.sends().length > 0) return true;
  return visibleQueuedEntries(current.queue.snapshot()).length > 0;
}
