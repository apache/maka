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
  AgentQueueMutationResult,
  AgentWork,
  AgentObservation,
  AgentSendResult,
} from '../../../../../packages/plugin-sdk/src/index.js';

import type { createRelayJournal, Pending } from './relayJournal';

export type Editor =
  | { kind: 'quick' }
  | { kind: 'call' }
  | { kind: 'note'; initial: string; targetKey?: string; resolve(text: string | null): void };

export function createRelayInput(
  current: () => Editor | null,
  set: (editor: Editor | null) => void,
) {
  function release(note: string | null = null) {
    const editor = current();
    set(null);
    if (editor?.kind === 'note') editor.resolve(note);
  }
  return {
    edit(kind: 'quick' | 'call' = 'quick') {
      if (!current()) set({ kind });
    },
    editNote(initial: string, targetKey?: string) {
      const previous = current();
      return new Promise<string | null>((resolve) => {
        set({ kind: 'note', initial, targetKey, resolve });
        if (previous?.kind === 'note') previous.resolve(null);
      });
    },
    release,
  };
}

export type Delivery = Extract<AgentSendResult, { kind: 'started' | 'queued' }>;
export type Preview = { raw: string; text: string };
export type RelayState =
  | { kind: 'idle' }
  | { kind: 'preparing'; raw: string; paused: boolean; saving: boolean }
  | ({ kind: 'preview'; deadline: number | null } & Preview)
  | { kind: 'sending' }
  | { kind: 'sent'; delivery: Delivery; stop?: 'busy' | 'failed' }
  | { kind: 'checking' }
  | Pending
  | {
      kind: 'error';
      message: 'Transcription failed' | 'Could not save the draft.' | 'Could not send the message.';
      text: string;
    };

export function steerSelection({
  run,
  session,
  rememberedBackend,
}: Pick<AgentObservation, 'run' | 'session' | 'rememberedBackend'>) {
  const delivery = 'steer';
  if (run?.backend === 'model') return { delivery, expectedRunId: run.runId };
  return {
    delivery,
    expectedRunId: run?.runId,
    backend: session.backend ?? rememberedBackend ?? undefined,
  };
}

const readRequest =
  /^(?:请帮我|请|帮我)?(?:查看|查询|检查|列出|总结|概括)(?:一下)?(?:今天|昨天|本周|上周|最近|最新|当前|这次|本次)?(?:的)?(?:测试|构建|运行|应用|系统|服务|项目|会议|工作|发布|登录页)?(?:日志|错误|警告|报告|结果|状态|进度|记录|纪要|改动|变更|重点|摘要|清单|工作|测试|布局)$/;
const englishReadRequest =
  /^(?:please )?(?:show|check|list|review|summarize) (?:the )?(?:latest |current |recent |today's |this week's )?(?:test |build |system |application |meeting |project |release |failing )?(?:logs?|errors?|warnings?|reports?|results?|status|progress|notes|changes|summary|tests?)$/i;
function complete(text: string) {
  const command = text.trim().replace(/[。.!！]$/, '');
  return readRequest.test(command) || englishReadRequest.test(command);
}

export function canAutoSend({ raw, text }: Preview) {
  return complete(raw) && complete(text);
}

export async function stopRelay(
  delivery: Delivery,
  io: {
    retract(revision: number): Promise<AgentQueueMutationResult>;
    work(): Promise<AgentWork>;
    stop(runId: string): Promise<void>;
  },
) {
  if (delivery.kind === 'started') return io.stop(delivery.runId);
  const result = await io.retract(delivery.revision);
  if (result.kind === 'committed') return;
  const work = await io.work();
  if (work.kind === 'cancelled') return;
  if (work.kind === 'delivered') return io.stop(work.execution.runId);
  if (work.kind === 'pending' && result.kind === 'revision_conflict') {
    const next = await io.retract(result.actual);
    if (next.kind === 'committed') return;
    return {
      ...delivery,
      revision: next.kind === 'revision_conflict' ? next.actual : result.actual,
    };
  }
  return delivery;
}

export function createRelay(actions: {
  change(state: RelayState): void;
  prepare(raw: string): Promise<string>;
  journal: ReturnType<typeof createRelayJournal>;
  stop(delivery: Delivery): Promise<void | Delivery>;
}) {
  const { journal } = actions;
  let current: RelayState = { kind: 'idle' };
  let timer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  const show = (state: RelayState) => {
    clearTimeout(timer);
    current = state;
    if (!disposed) actions.change(state);
  };
  const fail = (
    reason: unknown,
    message: Extract<RelayState, { kind: 'error' }>['message'],
    text = '',
  ) => {
    console.warn(message, reason);
    show({ kind: 'error', message, text });
  };
  const idle = () => show({ kind: 'idle' });
  const restored = (text: string) => {
    if (text) show({ kind: 'preview', raw: text, text, deadline: null });
    else idle();
  };
  const resume = async (dismiss?: string) => {
    const prior = current;
    show({ kind: 'checking' });
    try {
      const next = await journal.resume(dismiss);
      if (next.kind === 'draft') restored(next.text);
      else show(next);
    } catch (reason) {
      if (prior.kind === 'pending') {
        console.warn('Checking relay delivery', reason);
        show(prior);
      } else fail(reason, 'Could not save the draft.');
    }
  };
  const blocked = () =>
    current.kind === 'sending' || current.kind === 'pending' || current.kind === 'checking';
  const confirm = async (typed?: string) => {
    if (disposed || blocked() || current.kind === 'preparing') return;
    const text = typed?.trim() ?? (current.kind === 'preview' ? current.text : '');
    if (!text) return;
    show({ kind: 'sending' });
    try {
      if (typed !== undefined) await journal.save(text);
      const delivery = await journal.send();
      if (disposed) return;
      if (delivery.kind === 'pending') return show(delivery);
      if (delivery.kind === 'draft') return restored(delivery.text);
      show({ kind: 'sent', delivery });
      timer = setTimeout(idle, 2000);
    } catch (reason) {
      fail(reason, 'Could not send the message.', text);
    }
  };
  const pause = () => {
    if (current.kind === 'sent') idle();
    if (current.kind === 'preparing') current.paused = true;
    if (current.kind === 'preview' && current.deadline !== null)
      show({ ...current, deadline: null });
  };
  const cancel = async () => {
    if (current.kind === 'pending') return resume(current.id);
    if (blocked()) return;
    const prior = current;
    idle();
    if (prior.kind === 'preview' || (prior.kind === 'preparing' && prior.saving)) {
      try {
        await journal.clear();
      } catch (reason) {
        if (current.kind === 'idle') fail(reason, 'Could not save the draft.');
      }
    }
  };
  const preview = async (raw: string, spoken = false) => {
    if (disposed || blocked() || !raw.trim()) return;
    if (spoken && current.kind === 'preview') {
      const answer = raw.trim().replace(/[.!。！]+$/, '');
      if (/^(确认发送|确认|发送|confirm|send it)$/i.test(answer)) return confirm();
      if (/^(取消|算了|cancel)$/i.test(answer)) return cancel();
      raw = current.raw + '\n' + raw;
    }
    const pending = { kind: 'preparing' as const, raw, paused: false, saving: false };
    show(pending);
    try {
      const text = (await actions.prepare(raw)).trim().replace(/[ \t]+/g, ' ');
      if (disposed || current !== pending) return;
      pending.saving = true;
      await journal.save(text);
      if (disposed || current !== pending) return;
      const auto = !pending.paused && canAutoSend({ raw, text });
      show({ kind: 'preview', raw, text, deadline: auto ? Date.now() + 1500 : null });
      if (auto) timer = setTimeout(() => void confirm(), 1500);
    } catch (reason) {
      if (current === pending) fail(reason, 'Could not save the draft.', raw);
    }
  };
  return {
    preview,
    confirm,
    cancel,
    pause,
    resume,
    dictationFailed: (reason: unknown) => fail(reason, 'Transcription failed'),
    async stop() {
      if (current.kind !== 'sent' || current.stop === 'busy') return;
      const { delivery } = current;
      const operation = { kind: 'sent' as const, delivery, stop: 'busy' as const };
      show(operation);
      try {
        const pending = await actions.stop(delivery);
        if (current !== operation) return;
        if (!pending) idle();
        else show({ kind: 'sent', delivery: pending, stop: 'failed' });
      } catch (reason) {
        console.warn('Stopping relay message', reason);
        if (current === operation) show({ kind: 'sent', delivery, stop: 'failed' });
      }
    },
    dispose() {
      disposed = true;
      clearTimeout(timer);
    },
  };
}
