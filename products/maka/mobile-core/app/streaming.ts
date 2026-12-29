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
  AgentDeliveryPage,
  AgentHistoryChunk,
  AgentObservation,
  AgentPreviewPage,
} from './bridge';

type Delivery = Extract<AgentDeliveryPage, { kind: 'events' }>['events'][number];
type Step = { stepId: string; attemptId: string };

const attemptKey = (run: string, step: Step) => JSON.stringify([run, step.stepId, step.attemptId]);
const messageKey = (run: string, message: string, field: string) =>
  JSON.stringify([run, message, field]);

function historyPartKey(row: AgentHistoryChunk) {
  if (!row.runId) return;
  if (row.modelPart) return attemptKey(row.runId, row.modelPart) + '/' + row.modelPart.ordinal;
  if (row.messageId) return messageKey(row.runId, row.messageId, row.field);
}

export function historyBodyKey(row: AgentHistoryChunk) {
  return JSON.stringify([historyPartKey(row) ?? row.order, row.offset]);
}

export interface LiveToolPreview {
  toolUseId: string;
  name: string;
  inputPreview: string;
  running: boolean;
}

type LiveActivityEntry =
  | { kind: 'thinking'; key: string; text: string }
  | { kind: 'tool'; key: string; tool: LiveToolPreview };

export interface LivePreviewSnapshot {
  runId: string | null;
  thinking: string;
  body: string;
  bodyParts: { key: string; text: string }[];
  tools: LiveToolPreview[];
  activity: LiveActivityEntry[];
}

interface BytePart {
  key: string;
  runId: string;
  attempt: string;
  closedAt?: number;
  messageId?: string;
  sequence?: number;
  kind: 'thinking' | 'body' | 'tool_input' | 'tool_ready' | 'provider_running' | 'tool_running';
  ordinal: number | null;
  startedAt: number;
  arrival: number;
  toolUseId?: string;
  toolName?: string;
  text: string;
  startBytes: number;
  endBytes: number;
}

const isPreview = (part: BytePart) =>
  part.ordinal !== null || part.kind === 'tool_input' || part.kind === 'provider_running';

export class LivePreviewAccumulator {
  private parts = new Map<string, BytePart>();
  private producer?: {
    attempt: string;
    epoch: string;
    revision: number;
    dependsOn: number;
    accepted: number;
  };
  private closedAttempt?: string;
  private run?: { id: string | null; through: number };
  private messages: Readonly<AgentObservation['parts']> = [];
  private canonical = new Map<string, number>();
  private through = -1;

  reconnect() {
    // Keep displayed bytes until the new generation publishes its own evidence.
    this.through = -1;
    this.canonical.clear();
    this.run = undefined;
    this.messages = [];
  }

  replayAfter(historyThrough: number, obs: AgentObservation | null) {
    let after = historyThrough;
    if (obs) {
      after = Math.min(after, obs.through);
      for (const part of obs.parts) after = Math.min(after, part.startSequence - 1);
      for (const tool of obs.toolSeeds) after = Math.min(after, tool.startSequence - 1);
    }
    // Observation has no model parts. A missed interruption may be the only close
    // evidence for a preview that survived a generation change.
    if (!this.producer) return after;
    for (const part of this.parts.values()) {
      if (part.attempt === this.producer.attempt && part.closedAt === undefined && isPreview(part))
        return Math.min(after, this.producer.dependsOn);
    }
    return after;
  }

  private close(sequence: number, matches: (part: BytePart) => boolean) {
    for (const part of this.parts.values()) {
      if (matches(part)) part.closedAt ??= sequence;
    }
  }

  history(rows: readonly AgentHistoryChunk[], through: number | null) {
    this.through = through ?? -1;
    this.canonical.clear();
    for (const row of rows) {
      if (
        row.position.kind !== 'live' ||
        !row.runId ||
        row.role !== 'assistant' ||
        row.tool ||
        row.work
      )
        continue;
      // Tail reads may start mid-row. Only the bytes up to the published end are covered.
      const end = row.offset + Buffer.byteLength(row.text);
      const key = historyPartKey(row);
      if (key) this.canonical.set(key, end);
    }
    return this.publish();
  }

  observe(obs: AgentObservation) {
    if (!this.run || obs.through >= this.run.through) {
      const id = obs.run?.runId ?? null;
      this.run = { id, through: obs.through };
      this.messages = obs.parts;
      this.close(
        obs.through,
        (part) =>
          part.runId !== id ||
          ((part.kind === 'tool_ready' || part.kind === 'tool_running') &&
            !obs.toolSeeds.some((seed) => seed.toolUseId === part.toolUseId)) ||
          (part.messageId !== undefined && !obs.parts.some((p) => p.messageId === part.messageId)),
      );
    }
    return this.publish();
  }

  event({ runId, fact, sequence }: Delivery, obs: AgentObservation | null) {
    if (fact.kind === 'opened') {
      if (this.run && sequence <= this.run.through) return;
      this.messages = [];
      this.close(sequence, (part) => part.runId !== runId);
    } else if (this.run && this.run.id !== runId) return;
    if (!this.run || sequence > this.run.through) this.run = { id: runId, through: sequence };
    else if (
      fact.kind !== 'part_committed' &&
      fact.kind !== 'step_ended' &&
      fact.kind !== 'delta'
    ) {
      if (
        !('toolUseId' in fact) ||
        obs?.run?.runId !== runId ||
        !obs.toolSeeds.some(
          (seed) => seed.toolUseId === fact.toolUseId && sequence >= seed.startSequence,
        )
      )
        return;
    }
    if (fact.kind === 'ended') {
      this.close(sequence, (part) => part.runId === runId);
      this.run.id = null;
      this.messages = [];
    } else if ('toolUseId' in fact) {
      const key = messageKey(runId, fact.toolUseId, 'tool_input');
      if (fact.kind === 'executor_tool_progress') return;
      if ('name' in fact) {
        const prev = this.parts.get(key);
        const ready = fact.kind === 'tool_input_ready';
        this.parts.set(key, {
          key,
          runId,
          attempt: ready ? attemptKey(runId, fact) : (prev?.attempt ?? key),
          kind: ready
            ? fact.providerExecuted
              ? 'provider_running'
              : 'tool_ready'
            : 'tool_running',
          ordinal: null,
          startedAt: prev?.startedAt ?? sequence,
          arrival: prev?.arrival ?? this.parts.size,
          toolUseId: fact.toolUseId,
          toolName: fact.name,
          text: prev?.text ?? '',
          startBytes: prev?.startBytes ?? 0,
          endBytes: prev?.endBytes ?? 0,
        });
      } else {
        this.parts.delete(key);
      }
    } else if (fact.kind === 'part_committed' || fact.kind === 'step_ended') {
      const attempt = attemptKey(runId, fact);
      if (fact.kind === 'step_ended') this.closedAttempt = attempt;
      else if (this.producer?.attempt === attempt) {
        // Native preview suppresses the accepted prefix. Only close the exact displayed part.
        this.producer.accepted = Math.max(this.producer.accepted, fact.ordinal + 1);
      }
      this.messages = this.messages.filter(
        (p) =>
          p.stepId !== fact.stepId ||
          p.attemptId !== fact.attemptId ||
          (fact.kind === 'part_committed' && p.messageId !== fact.messageId),
      );
      this.close(sequence, (part) => {
        if (part.attempt !== attempt) return false;
        if (fact.kind === 'step_ended') {
          // Native tools can be dispatched after the model finishes its step.
          return part.kind !== 'tool_running' && (!fact.completed || part.kind !== 'tool_ready');
        }
        return part.ordinal !== null
          ? part.ordinal === fact.ordinal
          : part.messageId === fact.messageId;
      });
    } else if (fact.kind === 'executor_message_started') {
      const { stepId, attemptId, messageId } = fact;
      const start = { stepId, attemptId, messageId, startSequence: sequence };
      this.messages = [
        ...this.messages.filter((p) => p.stepId !== stepId || p.attemptId !== attemptId),
        { ...start, partId: 'text', textKind: 'text' },
        { ...start, partId: 'thinking', textKind: 'thinking' },
      ];
    } else if (fact.kind === 'delta' && fact.text) {
      const message = this.messages.find(
        (p) =>
          p.stepId === fact.stepId && p.attemptId === fact.attemptId && p.partId === fact.partId,
      );
      if (!message || sequence <= message.startSequence) return;
      const kind = message.textKind === 'thinking' ? 'thinking' : 'body';
      const key = messageKey(runId, message.messageId, kind);
      const prev = this.parts.get(key);
      if (
        sequence <= (prev?.sequence ?? -1) ||
        (this.canonical.has(key) && sequence <= this.through)
      )
        return;
      const startBytes = prev?.startBytes ?? this.canonical.get(key) ?? 0;
      this.parts.set(key, {
        key,
        runId,
        attempt: attemptKey(runId, fact),
        kind,
        ordinal: null,
        startedAt: message.startSequence,
        arrival: prev?.arrival ?? this.parts.size,
        messageId: message.messageId,
        sequence,
        text: (prev?.text ?? '') + fact.text,
        startBytes,
        endBytes: (prev?.endBytes ?? startBytes) + Buffer.byteLength(fact.text),
      });
    }
  }

  applyPreviewPage(page: AgentPreviewPage): LivePreviewSnapshot {
    // Empty retires a producer, not the text already shown to the reader.
    if (page.kind === 'empty') return this.publish();
    const attempt = attemptKey(page.runId, page);
    const previous = this.producer;
    if (
      (this.run && this.run.id !== page.runId) ||
      this.closedAttempt === attempt ||
      (previous && page.dependsOn < previous.dependsOn)
    )
      return this.publish();
    const same = previous?.attempt === attempt;
    if (same && previous.epoch === page.hostEpoch && page.revision < previous.revision)
      return this.publish();
    if (!same) this.close(page.dependsOn, (part) => part.attempt !== attempt && isPreview(part));
    const accepted = same ? previous.accepted : 0;
    this.producer = {
      attempt,
      epoch: page.hostEpoch,
      revision: page.revision,
      dependsOn: page.dependsOn,
      accepted,
    };
    for (const part of page.parts) {
      const field = part.field;
      const kind =
        field.kind === 'tool_input'
          ? 'tool_input'
          : field.textKind === 'thinking'
            ? 'thinking'
            : 'body';
      if (field.kind === 'text' && part.ordinal == null)
        throw new Error('Text preview has no ordinal');
      const key =
        field.kind === 'tool_input'
          ? messageKey(page.runId, field.toolUseId, 'tool_input')
          : attempt + '/' + part.ordinal;
      if ((this.canonical.get(key) ?? -1) >= part.totalBytes) continue;
      const prev = this.parts.get(key);
      if (
        prev?.closedAt !== undefined ||
        prev?.kind === 'tool_ready' ||
        prev?.kind === 'provider_running' ||
        prev?.kind === 'tool_running' ||
        (!prev && part.ordinal != null && part.ordinal < accepted)
      )
        continue;
      let startBytes = part.offset;
      let endBytes = startBytes + Buffer.byteLength(part.text);
      let nextText = part.text;

      // Keep a contiguous range: a gap cannot count as bytes we actually hold.
      if (prev && startBytes <= prev.endBytes && endBytes >= prev.startBytes) {
        if (startBytes >= prev.startBytes && endBytes <= prev.endBytes) continue;
        if (startBytes > prev.startBytes) {
          const overlap = prev.endBytes - startBytes;
          nextText =
            prev.text +
            (overlap
              ? Buffer.from(part.text, 'utf8').subarray(overlap).toString('utf8')
              : part.text);
          startBytes = prev.startBytes;
        } else if (endBytes < prev.endBytes) {
          const overlap = endBytes - prev.startBytes;
          nextText += overlap
            ? Buffer.from(prev.text, 'utf8').subarray(overlap).toString('utf8')
            : prev.text;
          endBytes = prev.endBytes;
        }
      }

      this.parts.set(key, {
        key,
        runId: page.runId,
        attempt,
        kind,
        ordinal: prev ? prev.ordinal : (part.ordinal ?? null),
        startedAt: prev?.startedAt ?? part.startedAt,
        arrival: prev?.arrival ?? this.parts.size,
        toolUseId: field.kind === 'tool_input' ? field.toolUseId : undefined,
        toolName: field.kind === 'tool_input' ? field.name : undefined,
        text: nextText,
        startBytes,
        endBytes,
      });
    }

    return this.publish();
  }

  private orderedParts(parts: BytePart[]): BytePart[] {
    if (parts.length < 2) return parts;
    const numbered: (BytePart & { ordinal: number })[] = [];
    const unnumbered: BytePart[] = [];
    for (const part of parts) {
      if (part.ordinal == null) unnumbered.push(part);
      else numbered.push(part as BytePart & { ordinal: number });
    }
    numbered.sort((a, b) => a.ordinal - b.ordinal || a.arrival - b.arrival);
    const byStart = (a: BytePart, b: BytePart) =>
      a.startedAt - b.startedAt || a.arrival - b.arrival;
    unnumbered.sort(byStart);

    // The wire sends ordinal-less tool inputs after the text parts in a cut.
    // Use their start time to splice them into model order, with arrival as the tie-breaker.
    const ordered: BytePart[] = [];
    let i = 0;
    for (const part of unnumbered) {
      while (i < numbered.length && byStart(numbered[i], part) < 0) ordered.push(numbered[i++]);
      ordered.push(part);
    }
    while (i < numbered.length) ordered.push(numbered[i++]);
    return ordered;
  }

  publish(): LivePreviewSnapshot {
    const runId = this.run?.id ?? null;
    const attempts = new Map<string, BytePart[]>();
    for (const [key, part] of this.parts) {
      const end = this.canonical.get(key);
      const covered =
        end === undefined
          ? part.closedAt !== undefined && part.closedAt <= this.through
          : end >= part.endBytes;
      if (covered || (runId !== null && part.runId !== runId)) {
        this.parts.delete(key);
        continue;
      }
      if (end !== undefined && end > part.startBytes) {
        part.text = Buffer.from(part.text, 'utf8')
          .subarray(end - part.startBytes)
          .toString('utf8');
        part.startBytes = end;
      }
      const group = attempts.get(part.attempt);
      if (group) group.push(part);
      else attempts.set(part.attempt, [part]);
    }

    const thinkingChunks: string[] = [];
    const bodyParts: LivePreviewSnapshot['bodyParts'] = [];
    const tools: LiveToolPreview[] = [];
    const activity: LiveActivityEntry[] = [];

    for (const parts of attempts.values()) {
      for (const part of this.orderedParts(parts)) {
        if (part.kind === 'thinking') {
          if (part.text.length > 0) {
            thinkingChunks.push(part.text);
            if (part.text.trim())
              activity.push({ kind: 'thinking', key: part.key, text: part.text });
          }
        } else if (part.kind === 'body') {
          if (part.text.length > 0)
            bodyParts.push({ key: JSON.stringify([part.key, part.startBytes]), text: part.text });
        } else if (part.toolUseId && part.toolName) {
          const tool = {
            toolUseId: part.toolUseId,
            name: part.toolName,
            inputPreview: part.text.slice(-160),
            running: part.kind === 'tool_running' || part.kind === 'provider_running',
          };
          tools.push(tool);
          activity.push({ kind: 'tool', key: part.key, tool });
        }
      }
    }
    return {
      runId,
      thinking: thinkingChunks.join('\n\n'),
      bodyParts,
      body: bodyParts.map((part) => part.text).join('\n\n'),
      tools,
      activity,
    };
  }
}
