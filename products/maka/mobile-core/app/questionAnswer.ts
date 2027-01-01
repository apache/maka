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

import type { InteractionAnswer } from '../../../../packages/plugin-sdk/src/generated/runtime';

export type QuestionAnswer = Extract<InteractionAnswer, { kind: 'question' }>;
export type QuestionValue = string | { custom: string } | null;
export type QuestionValues = Partial<Record<number, QuestionValue>>;

export function questionAnswer(
  count: number,
  values: QuestionValues,
  composing: ReadonlySet<number>,
): QuestionAnswer | null {
  if (!count || composing.size) return null;
  const answers: QuestionAnswer['answers'] = [];
  for (let index = 0; index < count; index++) {
    const draft = values[index];
    const value = draft !== null && typeof draft === 'object' ? draft.custom : draft;
    const answer = value === null ? null : value?.trim();
    if (answer === undefined || answer === '') return null;
    answers.push(answer);
  }
  return { kind: 'question', answers };
}
