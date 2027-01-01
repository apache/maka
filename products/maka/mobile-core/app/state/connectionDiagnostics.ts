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

import { host, platform, signal, untracked } from 'nsh';
import { appendStep, DiagnosticTimers, type ConnectionStep } from './connectionHistory.ts';

export type Policy = { enabled: boolean; hours: number; mb: number };
export type Volume = { id: string; first: number; bytes: number; current: boolean };
export type Index = { policy: Policy; volumes: Volume[]; epoch: number; fault: boolean };
const diagnosticEpoch = signal(0);
export const diagnosticTimers = new DiagnosticTimers();

export function setDiagnosticEpoch(epoch: number) {
  if (epoch === untracked(diagnosticEpoch)) return;
  diagnosticTimers.reset(epoch !== 0);
  diagnosticEpoch.set(epoch);
}

export const revision = signal(0);

export function startConnectionDiagnostics() {
  if (platform.os !== 'ios') return;
  host.on('ios.connectionDiagnostic', (payload) => {
    if ((payload as { fault?: boolean }).fault) setDiagnosticEpoch(0);
    revision.update((n) => n + 1);
  });
}

export function recordStep(step: ConnectionStep & { epoch?: number; generation?: number }) {
  const epoch = step.epoch ?? diagnosticEpoch();
  if (platform.os !== 'ios' || !epoch || epoch !== diagnosticEpoch()) return;
  void host
    .call('ios.diagnostics', {
      kind: 'record',
      step: {
        epoch,
        stage: step.stage,
        ms: step.ms,
        outcome: step.outcome,
        root: step.root,
        generation: step.generation,
      },
    })
    .catch((cause) => console.warn('Diagnostic record failed', cause));
}

export async function updateLogs(
  command: { kind: 'list' } | { kind: 'clear' } | { kind: 'configure'; policy: Policy },
) {
  const index = (await host.call('ios.diagnostics', command)) as Index;
  if (command.kind !== 'list') {
    setDiagnosticEpoch(index.epoch);
    revision.update((n) => n + 1);
  }
  return index;
}

export async function readLog(id?: string) {
  const rows = (await host.call(
    'ios.diagnostics',
    id ? { kind: 'read', id } : { kind: 'preview' },
  )) as unknown[];
  return rows.map((row, i) => {
    const [step] = appendStep([], row);
    if (!step) throw new Error('Invalid connection log');
    return { ...step, sequence: rows.length - i };
  });
}
