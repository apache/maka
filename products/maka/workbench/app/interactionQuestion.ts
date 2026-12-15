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

export type QuestionAnswerDraft = {
  other: boolean;
  value: string | null | undefined;
};

export function clampQuestionStep(step: number, count: number): number {
  if (count <= 1) return 0;
  return Math.min(Math.max(0, step), count - 1);
}

export function isQuestionAnswerReady(part: QuestionAnswerDraft | undefined): boolean {
  return (
    part !== undefined &&
    (part.value === null || (typeof part.value === 'string' && part.value.trim().length > 0))
  );
}

export function findUnansweredQuestionStep(
  from: number,
  count: number,
  answers: readonly QuestionAnswerDraft[],
): number | null {
  if (count <= 1) return null;
  for (let i = from + 1; i < count; i += 1) {
    if (!isQuestionAnswerReady(answers[i])) return i;
  }
  for (let i = 0; i < from; i += 1) {
    if (!isQuestionAnswerReady(answers[i])) return i;
  }
  return null;
}

export function nextQuestionStep(
  from: number,
  count: number,
  answers: readonly QuestionAnswerDraft[],
): number {
  if (count <= 1) return 0;
  const unanswered = findUnansweredQuestionStep(from, count, answers);
  if (unanswered !== null) return unanswered;
  return Math.min(from + 1, count - 1);
}
