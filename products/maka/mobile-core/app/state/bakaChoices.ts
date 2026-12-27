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

import type { ServiceMethods } from '../bridge';
import {
  buildChoiceRespondInput,
  type BakaChoiceDraft,
} from '../../../workbench/app/bakaChoicesCore.ts';

type Agent = ServiceMethods['agent'];
type Outbox = Agent['bakaOutbox']['output'];
export type BakaHead = Outbox & { generation: number };
export type Choice = NonNullable<Outbox['openChoices']>[number];
export type ChoiceResult =
  | Agent['respondBakaChoice']['output']
  | Agent['dismissBakaChoice']['output'];

export function bakaHead(
  previous: BakaHead | undefined,
  outbox: Outbox,
  generation: number,
): BakaHead {
  const head = { ...outbox, generation };
  if (!previous || previous.generation !== generation || previous.sessionId !== head.sessionId)
    return head;
  // A watch replay can lag a mutation receipt. A sequence never reopens.
  if (head.through < previous.through && head.activeSessionId === previous.activeSessionId)
    return previous;
  if (head.openChoices?.length) {
    const open = new Set(previous.openChoices?.map((card) => card.sequence));
    head.openChoices = head.openChoices.filter(
      (card) => card.sequence > previous.through || open.has(card.sequence),
    );
  }
  return head;
}

export function activeChoices(
  head: BakaHead | undefined,
  sessionId: string,
  generation: number | undefined,
) {
  if (
    !head?.enabled ||
    !head.isBaka ||
    head.generation !== generation ||
    head.activeSessionId !== sessionId ||
    head.sessionId !== sessionId
  )
    return [];
  return (
    head.openChoices
      ?.filter((card) => !card.choices.resolution)
      .map((card) => ({ ...card, generation: head.generation })) ?? []
  );
}

export function choiceRequest(sessionId: string, card: Choice, draft: BakaChoiceDraft | 'dismiss') {
  const { sequence, choices } = card;
  if (choices.resolution) return;
  if (draft === 'dismiss')
    return {
      method: 'dismissBakaChoice' as const,
      input: { sessionId, sequence, choiceId: choices.id },
    };
  const input = buildChoiceRespondInput(sessionId, sequence, choices, draft);
  if (input) return { method: 'respondBakaChoice' as const, input };
}
