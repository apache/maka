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

import type {
  ComposerIntake,
  QuickOpenSessionOptions,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { botPayloadForEntry, type HistoryEntry } from './history.ts';

export interface BotIntakeStream {
  next(): Promise<unknown>;
  close(): void;
}

export interface SendToBotDeps {
  isActive(): boolean;
  openBotSession(): Promise<string>;
  openSession(sessionId: string, options?: QuickOpenSessionOptions): Promise<boolean>;
  beginIntake(sessionId: string, input: ComposerIntake): BotIntakeStream;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

async function drainIntake(stream: BotIntakeStream): Promise<string | undefined> {
  let textFallback: string | undefined;
  try {
    while (true) {
      const update = await stream.next();
      if (update === null) break;
      const record = asRecord(update);
      if (!record) continue;
      if (record.kind === 'text' && typeof record.text === 'string') {
        const trimmed = record.text.trim();
        if (trimmed) textFallback = trimmed;
      } else if (record.kind === 'failed' || record.kind === 'notice') {
        const message =
          typeof record.error === 'string' && record.error.trim().length > 0
            ? record.error
            : 'Could not attach the file.';
        throw new Error(message);
      }
    }
    return textFallback;
  } finally {
    stream.close();
  }
}

/**
 * Sends a clipboard history entry to Maka Bot using the same Host openBot + launcher
 * openSession bridge as quick-chat, and stages binary images/PDFs/files via ScopedHost intake.
 */
export async function sendClipboardEntryToBot(
  entry: HistoryEntry,
  deps: SendToBotDeps,
): Promise<boolean> {
  const payload = botPayloadForEntry(entry);
  if (!payload || !deps.isActive()) return false;

  const sessionId = await deps.openBotSession();
  if (!deps.isActive()) return false;

  if (payload.kind === 'text') {
    return await deps.openSession(sessionId, {
      target: 'launcher',
      initialMessage: payload.text,
      preserveDraft: true,
    });
  }

  const intake: ComposerIntake =
    payload.kind === 'files'
      ? { kind: 'paste', uris: [...payload.paths], files: [] }
      : {
          kind: 'paste',
          uris: [],
          files: [{ name: payload.name, mime: payload.mime, data: payload.data }],
        };
  const fallbackText = await drainIntake(deps.beginIntake(sessionId, intake));
  if (!deps.isActive()) return false;

  return await deps.openSession(sessionId, {
    target: 'launcher',
    ...(fallbackText ? { initialMessage: fallbackText, preserveDraft: true } : {}),
  });
}
