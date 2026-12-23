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

import type { ResourceUpdate } from '../../../../packages/plugin-sdk/src/index.js';

const RUNNABLE_SHELL_LANGUAGES = [
  'bash',
  'sh',
  'zsh',
  'fish',
  'shell',
  'shellscript',
  'dash',
  'ksh',
  'ash',
  'powershell',
  'pwsh',
  'cmd',
  'bat',
] as const;

const RUNNABLE_SHELL_LANGUAGE_SET = new Set<string>(RUNNABLE_SHELL_LANGUAGES);
const RUNNABLE_SHELL_FENCE = new RegExp(
  `(?:^|\\n)[ \\t]*(?:\\x60{3,}|~{3,})[ \\t]*(?:${RUNNABLE_SHELL_LANGUAGES.join('|')})(?=[ \\t\\r\\n]|$)`,
  'i',
);

export function isRunnableShellLanguage(language: string | null | undefined): boolean {
  if (!language) return false;
  return RUNNABLE_SHELL_LANGUAGE_SET.has(language.trim().toLowerCase());
}

export function markdownHasRunnableShellBlock(markdown: string): boolean {
  return RUNNABLE_SHELL_FENCE.test(markdown);
}

export function codeRunKey(
  scope: string,
  language: string | null | undefined,
  code: string,
): string {
  return `${scope}\u0000${(language ?? '').trim().toLowerCase()}\u0000${code}`;
}

export type CodeRunStatus =
  | 'starting'
  | 'running'
  | 'completed'
  | 'failed'
  | 'timed_out'
  | 'cancelled'
  | 'orphaned'
  | 'error';

export type CodeRunView = {
  status: CodeRunStatus;
  command: string;
  language: string | null;
  ref: string | null;
  stdout: string;
  stderr: string;
  stdoutTruncated: boolean;
  stderrTruncated: boolean;
  redacted: boolean;
  exitCode: number | null;
  failure: string | null;
  error: string | null;
  stopping: boolean;
};

export type CodeRunWatchEvent =
  | { kind: 'update'; value: ResourceUpdate }
  | { kind: 'failed'; message: string };

export type CodeRunWatch = {
  next(): Promise<CodeRunWatchEvent | null>;
  close(): Promise<void>;
};

export type CodeRunTransport = {
  start(command: string): Promise<ResourceUpdate>;
  watch(ref: string): Promise<CodeRunWatch>;
  stop(ref: string): Promise<ResourceUpdate>;
};

export function codeRunActive(status: CodeRunStatus): boolean {
  return status === 'starting' || status === 'running';
}

export function createCodeRunView(
  command: string,
  language: string | null | undefined,
): CodeRunView {
  return {
    status: 'starting',
    command,
    language: language?.trim() || null,
    ref: null,
    stdout: '',
    stderr: '',
    stdoutTruncated: false,
    stderrTruncated: false,
    redacted: false,
    exitCode: null,
    failure: null,
    error: null,
    stopping: false,
  };
}

export function applyCodeRunUpdate(previous: CodeRunView, update: ResourceUpdate): CodeRunView {
  const result = update.result;
  if (result.kind !== 'shell_run') return previous;
  const output = result.output;
  let stdout = previous.stdout;
  let stderr = previous.stderr;
  let stdoutTruncated = previous.stdoutTruncated;
  let stderrTruncated = previous.stderrTruncated;
  let redacted = previous.redacted;
  if (output?.mode === 'pipes') {
    stdout = output.stdout;
    stderr = output.stderr;
    stdoutTruncated = output.stdoutTruncated;
    stderrTruncated = output.stderrTruncated;
    redacted = output.redacted;
  } else if (output?.mode === 'pty') {
    stdout = output.screen;
    stderr = '';
    stdoutTruncated = output.truncated;
    stderrTruncated = false;
    redacted = output.redacted;
  }
  const status = result.status;
  return {
    ...previous,
    status,
    ref: result.ref || previous.ref,
    stdout,
    stderr,
    stdoutTruncated,
    stderrTruncated,
    redacted,
    exitCode: typeof result.exitCode === 'number' ? result.exitCode : null,
    failure: result.failureMessage ?? null,
    error: null,
    stopping: codeRunActive(status) ? previous.stopping : false,
  };
}

function errorMessage(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}

function closeQuietly(watch: CodeRunWatch | null): void {
  if (!watch) return;
  try {
    const closing = watch.close();
    if (closing && typeof closing.catch === 'function') void closing.catch(() => undefined);
  } catch {
    // The original observation is already gone.
  }
}

export function createCodeRunStore(options?: { limit?: number }) {
  type Record = {
    view: CodeRunView;
    generation: number;
    transport: CodeRunTransport | null;
    watch: CodeRunWatch | null;
  };
  const limit = options?.limit ?? 100;
  const records = new Map<string, Record>();
  const listeners = new Map<string, Set<() => void>>();

  const publish = (key: string, record: Record) => {
    const current = listeners.get(key);
    if (!current) return;
    for (const listener of [...current]) listener();
  };

  const prune = () => {
    if (records.size <= limit) return;
    for (const [key, record] of records) {
      if (records.size <= limit) break;
      if (!codeRunActive(record.view.status)) records.delete(key);
    }
  };

  const owns = (key: string, record: Record, generation: number) =>
    records.get(key) === record && record.generation === generation;

  const update = (key: string, record: Record, next: CodeRunView) => {
    record.view = next;
    publish(key, record);
  };

  const fail = (key: string, record: Record, generation: number, reason: unknown) => {
    if (!owns(key, record, generation)) return;
    const active = codeRunActive(record.view.status);
    update(key, record, {
      ...record.view,
      status: active ? 'orphaned' : record.view.status,
      stopping: false,
      error: errorMessage(reason),
    });
  };

  const watchRun = async (
    key: string,
    record: Record,
    generation: number,
    transport: CodeRunTransport,
    ref: string,
  ) => {
    let watch: CodeRunWatch;
    try {
      watch = await transport.watch(ref);
    } catch (reason) {
      fail(key, record, generation, reason);
      return;
    }
    if (!owns(key, record, generation) || !codeRunActive(record.view.status)) {
      closeQuietly(watch);
      return;
    }
    record.watch = watch;
    try {
      while (owns(key, record, generation) && record.watch === watch) {
        const event = await watch.next();
        if (!owns(key, record, generation) || record.watch !== watch) break;
        if (event === null) {
          if (codeRunActive(record.view.status)) {
            update(key, record, {
              ...record.view,
              status: 'orphaned',
              stopping: false,
              error: 'The command observation closed before the result was known.',
            });
          }
          break;
        }
        if (event.kind === 'failed') throw new Error(event.message);
        update(key, record, applyCodeRunUpdate(record.view, event.value));
        if (!codeRunActive(record.view.status)) break;
      }
    } catch (reason) {
      if (owns(key, record, generation) && record.watch === watch) {
        fail(key, record, generation, reason);
      }
    } finally {
      if (record.watch === watch) record.watch = null;
      closeQuietly(watch);
    }
  };

  const start = async (
    key: string,
    record: Record,
    generation: number,
    transport: CodeRunTransport,
  ) => {
    try {
      const started = await transport.start(record.view.command);
      if (!owns(key, record, generation)) return;
      update(key, record, applyCodeRunUpdate(record.view, started));
      const ref = record.view.ref;
      if (!ref || !codeRunActive(record.view.status)) return;
      await watchRun(key, record, generation, transport, ref);
    } catch (reason) {
      if (!owns(key, record, generation)) return;
      update(key, record, {
        ...record.view,
        status: 'error',
        stopping: false,
        error: errorMessage(reason),
      });
    }
  };

  return {
    get(key: string): CodeRunView | null {
      return records.get(key)?.view ?? null;
    },
    subscribe(key: string, listener: () => void): () => void {
      let set = listeners.get(key);
      if (!set) {
        set = new Set();
        listeners.set(key, set);
      }
      set.add(listener);
      return () => {
        const current = listeners.get(key);
        if (!current) return;
        current.delete(listener);
        if (current.size === 0) listeners.delete(key);
      };
    },
    run(
      key: string,
      input: { command: string; language: string | null | undefined; transport: CodeRunTransport },
    ): boolean {
      const existing = records.get(key);
      if (existing && codeRunActive(existing.view.status)) return false;
      const record: Record = {
        view: createCodeRunView(input.command, input.language),
        generation: (existing?.generation ?? 0) + 1,
        transport: input.transport,
        watch: null,
      };
      records.delete(key);
      records.set(key, record);
      prune();
      publish(key, record);
      void start(key, record, record.generation, input.transport);
      return true;
    },
    stop(key: string): void {
      const record = records.get(key);
      if (!record || record.view.stopping || !record.view.ref) return;
      if (!codeRunActive(record.view.status)) return;
      const transport = record.transport;
      if (!transport) return;
      const generation = record.generation;
      const ref = record.view.ref;
      update(key, record, { ...record.view, stopping: true, error: null });
      void (async () => {
        try {
          const stopped = await transport.stop(ref);
          if (!owns(key, record, generation)) return;
          const next = { ...applyCodeRunUpdate(record.view, stopped), stopping: false };
          update(key, record, next);
          if (!codeRunActive(next.status) && record.watch) {
            const watch = record.watch;
            record.watch = null;
            closeQuietly(watch);
          }
        } catch (reason) {
          if (!owns(key, record, generation)) return;
          update(key, record, {
            ...record.view,
            stopping: false,
            error: errorMessage(reason),
          });
        }
      })();
    },
  };
}

export const codeBlockRunStore = createCodeRunStore();

function codeFence(text: string, language: string): string {
  const ticks = Math.max(3, ...(text.match(/`+/g) ?? []).map((run) => run.length + 1));
  const fence = '`'.repeat(ticks);
  return `${fence}${language}\n${text.replace(/\r\n/g, '\n')}\n${fence}`;
}

function outcomeDescription(view: CodeRunView): string {
  switch (view.status) {
    case 'starting':
    case 'running':
      return 'still running';
    case 'completed':
      return view.exitCode !== null ? `exit code ${view.exitCode}` : 'completed';
    case 'failed': {
      const code = view.exitCode !== null ? ` with exit code ${view.exitCode}` : '';
      return view.failure ? `failed${code}: ${view.failure}` : `failed${code}`;
    }
    case 'timed_out':
      return view.exitCode !== null ? `timed out with exit code ${view.exitCode}` : 'timed out';
    case 'cancelled':
      return 'stopped';
    case 'orphaned':
      return 'outcome unknown';
    case 'error':
      return view.error ? `could not run: ${view.error}` : 'could not run';
  }
}

export function formatCodeRunContinuation(view: CodeRunView): string {
  const parts = [
    'I ran this command in the workspace:',
    '',
    codeFence(view.command, (view.language ?? 'sh').trim().toLowerCase() || 'sh'),
    '',
  ];
  if (view.status === 'error') {
    parts.push(`The command could not be run${view.error ? `: ${view.error}` : '.'}`);
  } else {
    parts.push(`Status: ${outcomeDescription(view)}`);
    if (view.stdout !== '') {
      parts.push('', 'Standard output:', codeFence(view.stdout, ''));
    }
    if (view.stderr !== '') {
      parts.push('', 'Standard error:', codeFence(view.stderr, ''));
    }
    if (view.stdout === '' && view.stderr === '') {
      parts.push('', 'Output: (none)');
    }
    if (view.stdoutTruncated || view.stderrTruncated) {
      parts.push('', 'The recorded output was truncated.');
    }
    if (view.redacted) {
      parts.push('', 'The Host redacted parts of the recorded output.');
    }
  }
  parts.push('', 'Continue based on this result.');
  return parts.join('\n');
}
