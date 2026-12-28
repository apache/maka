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

import { reportedImageSession } from '../../../workbench/app/bakaTranscriptCore.ts';
import type { AgentHistoryChunk } from '../bridge';
import type { HistoryRow } from './chat';

export type ReplyArtifact = { kind: 'artifact'; id: string; sessionId?: string };

type Report = Pick<AgentHistoryChunk, 'role' | 'field' | 'work' | 'foldedWork' | 'text'> & {
  origin?: NonNullable<AgentHistoryChunk['origin']>;
};

export function attachmentReports(rows: readonly HistoryRow[]) {
  const turns = new Map<string, Report[]>();
  for (const row of rows) {
    const { position, turnId, work, foldedWork, origin } = row.first;
    if (position.kind !== 'live' || !turnId) continue;
    if (!origin && !work?.reportedAttachments?.length && !foldedWork?.reportedAttachments?.length)
      continue;
    const report = {
      role: row.first.role,
      field: row.first.field,
      origin: origin ?? undefined,
      work,
      foldedWork,
      text: row.text,
    };
    const reports = turns.get(turnId);
    if (reports) reports.push(report);
    else turns.set(turnId, [report]);
  }
  return turns;
}

export function liveReplyTurnId(
  run: { runId: string; turnId: string } | null | undefined,
  previewRunId: string | null | undefined,
): string | undefined {
  return run && previewRunId && run.runId === previewRunId ? run.turnId : undefined;
}

export function replyAttachment(
  target: string,
  current: string,
  turn: AgentHistoryChunk | string | undefined,
  reports: () => ReadonlyMap<string, Report[]>,
): ReplyArtifact | undefined {
  const match =
    /^(?:attachment:|maka:\/\/runtime\/attachments\/|maka:\/\/session\/([A-Za-z0-9_-]+)\/attachments\/)([A-Za-z0-9_-]+)$/.exec(
      target,
    );
  if (!match) return;
  const id = match[2]!;
  const turnId =
    typeof turn === 'string'
      ? turn || undefined
      : turn?.position.kind === 'live'
        ? (turn.turnId ?? undefined)
        : undefined;
  const sessionId =
    match[1] ?? (turnId && reportedImageSession(reports().get(turnId) ?? [], target));
  return sessionId && sessionId !== current
    ? { kind: 'artifact', id, sessionId }
    : { kind: 'artifact', id };
}
