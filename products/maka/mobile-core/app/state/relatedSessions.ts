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

import type { AgentSession } from '../bridge';

type Scope = { kind: 'children' | 'side_questions'; sessionId: string };
type Watch = { revision?: string; request?: object };

export function relatedSessionsModel(scope: Scope) {
  let generation: number | undefined;
  let active: Watch | undefined;

  const current = (watch: Watch, request: object, connected: number | undefined) =>
    active === watch && watch.request === request && generation === connected;

  return {
    connect(connected: number | undefined): null | undefined {
      if (generation === connected) return;
      generation = connected;
      active = undefined;
      return null;
    },
    start() {
      const watch: Watch = {};
      active = watch;
      return watch;
    },
    stop(watch: Watch) {
      if (active === watch) active = undefined;
    },
    receive(watch: Watch, revision: string, connected: number | undefined): object | undefined {
      if (active !== watch || generation !== connected || watch.revision === revision) return;
      const request = {};
      watch.revision = revision;
      watch.request = request;
      return request;
    },
    current,
    complete(
      watch: Watch,
      request: object,
      connected: number | undefined,
      sessions: AgentSession[],
    ): AgentSession[] | undefined {
      if (!current(watch, request, connected)) return;
      return scope.kind === 'children'
        ? sessions
            .filter((session) => !session.branch?.side)
            .sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0) || a.id.localeCompare(b.id))
        : sessions.filter(
            (session) => session.branch?.side && session.branch.sessionId === scope.sessionId,
          );
    },
    fail(watch: Watch, request: object | undefined, connected: number | undefined): boolean {
      if (
        active !== watch ||
        generation !== connected ||
        (request !== undefined && watch.request !== request)
      )
        return false;
      watch.revision = undefined;
      watch.request = undefined;
      return true;
    },
  };
}
