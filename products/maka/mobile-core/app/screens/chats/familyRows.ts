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

import type { AgentSession } from '../../bridge';

type Session = Pick<AgentSession, 'id' | 'title' | 'activity'>;

export function activeTaskRows(children: readonly AgentSession[], parentId: string) {
  return familyRows(
    children,
    parentId,
    (child) => !child.archived && child.parentSessionId === parentId && child.activity !== 'idle',
  );
}

export function familyRows<T extends Session>(
  sessions: readonly T[],
  currentId: string,
  visible?: (session: T) => boolean,
) {
  const groups: Record<Session['activity'], T[]> = { waiting: [], working: [], idle: [] };
  // A duplicate keeps its number even if its activity changes or one of the siblings is self.
  const counts = new Map<string, number>();
  const ordinals = new Map<string, number>();
  for (const session of sessions) {
    const ordinal = (counts.get(session.title) ?? 0) + 1;
    counts.set(session.title, ordinal);
    if (ordinal > 1) ordinals.set(session.id, ordinal);
    if (session.id !== currentId && (!visible || visible(session)))
      groups[session.activity].push(session);
  }
  const { waiting, working, idle } = groups;
  return {
    rows: waiting.concat(working, idle),
    waiting: waiting.length,
    running: working.length,
    ordinal: (session: T) =>
      counts.get(session.title)! > 1 ? (ordinals.get(session.id) ?? 1) : undefined,
  };
}

// Offer only one stop: at the scroll edge a second one consumes a drag to resize the sheet.
export function familyDetent(
  rows: number,
  height: number,
  scale: number,
  keyboardHeight: number,
): 'medium' | 'large' {
  // Reserve 352pt for the header, current title, section summary, three rows and safe area.
  return rows <= 3 && keyboardHeight === 0 && scale <= 1.2 && height / 2 >= 352 * scale
    ? 'medium'
    : 'large';
}
