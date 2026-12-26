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

import type { Spec } from '@json-render/core';
import { cleanup, computed, effect, linkedSignal, signal, Text, View } from 'nsh';
import { TextView } from 'nsh/base';
import { useOptionalHost } from './host';
import { tr } from './locale';
import { CodeBlockAction, codeBlockActions, codeBlockStyles } from './codeBlockLook';
import { mermaidExtensions } from './MermaidView';
import { themeExtensions } from './ThemeCard';
import { specComponentRegistry } from './spec/components.tsx';
import { SpecRenderer } from './spec/runtime.tsx';
import { SpecSession } from './spec/session.ts';
import { SpecProblem } from './spec/SpecProblem';
import { repairSpec, validateRepair, type RepairContext } from './spec/repair.ts';
import { errorMessage } from './text-value';
import { ActionButton, Button, C, captionTextStyle, PILL, quietFocusStyle, radius } from './ui';

export const specExtensions = [{ name: 'spec', language: 'spec' }];
export const markdownExtensions = [...mermaidExtensions, ...specExtensions, ...themeExtensions];

function SpecSource(props: { source(): string }) {
  return (
    <TextView
      document={{ blocks: [{ type: 'codeBlock', language: 'json', code: props.source() }] }}
      selectable
      renderCodeBlockAction={(action) => <CodeBlockAction action={action} />}
      codeBlockActions={codeBlockActions()}
      styles={codeBlockStyles(C.text, 12)}
    />
  );
}

function SpecSourceToggle(props: { source(): string }) {
  const shown = signal(false);
  const label = () => (shown() ? tr('Hide spec source') : tr('Show spec source'));
  return (
    <>
      <View style={{ flexDirection: 'row', justifyContent: 'flex-end' }}>
        <Button
          accessibilityLabel={label()}
          style={{ padding: 4, borderRadius: radius(PILL) }}
          focusStyle={quietFocusStyle()}
          onPress={() => shown.set(!shown())}
        >
          <Text style={{ ...captionTextStyle, color: C.muted }}>{label()}</Text>
        </Button>
      </View>
      <If when={shown()}>
        <SpecSource source={props.source} />
      </If>
    </>
  );
}

type Repair =
  | { kind: 'idle' }
  | { kind: 'running' | 'cancelling'; controller: AbortController }
  | { kind: 'failed'; reason: string };

function FailedSpec(props: {
  source: string;
  reason: string;
  sessionId?: string;
  repairContext?(): RepairContext;
  apply(source: string): void;
}) {
  const host = useOptionalHost();
  const repair = linkedSignal<Repair>(() => {
    props.source;
    props.sessionId;
    return { kind: 'idle' };
  });
  const active = computed(() => {
    const current = repair();
    return 'controller' in current ? current.controller : undefined;
  });
  const actionWidth = signal<number | undefined>(undefined);
  effect(() => {
    const controller = active();
    if (controller) cleanup(() => controller.abort());
  });

  async function regenerate() {
    const current = repair();
    if (current.kind === 'cancelling') return;
    if (current.kind === 'running') {
      repair.set({ kind: 'cancelling', controller: current.controller });
      current.controller.abort();
      return;
    }
    if (!host || !props.sessionId) return;
    const controller = new AbortController();
    repair.set({ kind: 'running', controller });
    try {
      const result = await repairSpec(
        host,
        props.sessionId,
        props.source,
        props.reason,
        props.repairContext?.(),
        controller.signal,
      );
      if (active() !== controller) return;
      if (result === null || controller.signal.aborted) repair.set({ kind: 'idle' });
      else props.apply(result);
    } catch (error) {
      if (active() === controller) repair.set({ kind: 'failed', reason: errorMessage(error) });
    }
  }

  const busy = () => !!active();
  const details = () => {
    const current = repair();
    return current.kind === 'failed' && current.reason !== props.reason
      ? `${props.reason}\n${current.reason}`
      : props.reason;
  };

  return (
    <SpecProblem
      title={
        busy()
          ? tr('Regenerating interface…')
          : repair().kind === 'failed'
            ? tr('Could not regenerate the interface.')
            : undefined
      }
      reason={details()}
      source={() => <SpecSource source={() => props.source} />}
      actions={
        <If when={!!host && !!props.sessionId && !!props.source.trim()}>
          <View
            style={{ width: busy() ? actionWidth() : undefined }}
            onLayout={({ bounds }) => {
              if (!busy()) actionWidth.set(bounds.size.width);
            }}
          >
            <ActionButton
              label={busy() ? tr('Cancel') : tr('Regenerate interface')}
              tone="default"
              icon={busy() ? 'close' : 'refresh'}
              disabled={repair().kind === 'cancelling'}
              onPress={() => void regenerate()}
            />
          </View>
        </If>
      }
    />
  );
}

export function SpecView(props: {
  source(): string;
  streaming?(): boolean;
  canRepairSpec?(): boolean;
  sessionId?: string;
  repairContext?(): RepairContext;
  openLink?(target: string, restoreFocus: () => boolean): Promise<void>;
}) {
  let session = new SpecSession();
  const source = computed(() => props.source());
  const streaming = computed(() => props.streaming?.() ?? false);
  const card = linkedSignal(() => {
    const text = source();
    return { text, sessionId: props.sessionId, frame: session.ingest(text, streaming()) };
  });
  const readySpec = (): Spec | null => {
    const { frame } = card();
    return frame.kind === 'ready' ? frame.spec : null;
  };
  const reason = () => {
    const { frame } = card();
    return frame.kind === 'error' ? frame.reason : '';
  };

  return (
    <View style={{ width: '100%', minWidth: 0, gap: 8 }}>
      <If when={readySpec() !== null}>
        <SpecRenderer
          spec={() => readySpec()!}
          session={session}
          registry={specComponentRegistry}
          sessionId={props.sessionId}
          openLink={props.openLink}
        />
        <SpecSourceToggle source={() => card().text} />
      </If>
      <If when={card().frame.kind === 'loading'}>
        <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Rendering interface…')}</Text>
      </If>
      <If when={card().frame.kind === 'error'}>
        <FailedSpec
          source={card().text}
          reason={reason()}
          sessionId={props.canRepairSpec?.() ? card().sessionId : undefined}
          repairContext={props.repairContext}
          apply={(text) => {
            const candidate = new SpecSession();
            const frame = candidate.ingest(text, false);
            if (frame.kind === 'error') throw new Error(frame.reason);
            if (frame.kind !== 'ready') throw new Error('Incomplete repair');
            validateRepair(frame.spec);
            session = candidate;
            card.set({ text, sessionId: props.sessionId, frame });
          }}
        />
      </If>
    </View>
  );
}
