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

import {
  cleanup,
  computed,
  effect,
  lifecycle,
  nativeComponent,
  signal,
  Text,
  token,
  View,
  windowSize,
} from 'nsh';
import type { ComputerStageSnapshot } from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { watchHost } from '../../bridge';
import { tr } from '../../locale';
import type { RunTarget } from '../../state/chat';
import { activeHostInfo } from '../../state/hostPool';
import { spacing, type } from '../../theme/tokens';
import { Button, Icon } from '../../ui';

type Source = Omit<RunTarget, 'runId'> & {
  bindingId: string;
  targetId: string;
  revision: number;
};

const LiveFrame = nativeComponent<{ source: Source }, { ready: {}; unavailable: {} }>(
  'MakaComputerFrame',
  { props: ['source'], events: ['ready', 'unavailable'] },
);

let watchId = 0;

export function ComputerPreview(props: { active: boolean; run: RunTarget | null }) {
  const runs = computed(() => {
    const run = props.run;
    if (!run || !props.active || lifecycle() !== 'active') return [];
    const host = activeHostInfo(run.rootId);
    return host?.generation === run.generation && host.endpoints.includes('computer') ? [run] : [];
  });
  return (
    <Each
      of={runs()}
      key={(run) => JSON.stringify([run.rootId, run.generation, run.sessionId, run.runId])}
    >
      {(run) => <Stage run={run()} />}
    </Each>
  );
}

function Stage(props: { run: RunTarget }) {
  const { rootId, generation, sessionId } = props.run;
  const expired = signal(false);
  const sources = signal<Source[]>([]);
  const close = watchHost<ComputerStageSnapshot>(
    rootId,
    generation,
    'computer:' + ++watchId,
    'watchStage',
    { sessionId },
    (stage) => {
      const target = stage.targets.find((t) => t.id === stage.activeTargetId);
      if (
        stage.sessionId !== sessionId ||
        !stage.bindingId ||
        !target?.id ||
        !Number.isSafeInteger(target.revision)
      ) {
        if (sources().length || stage.sessionId !== sessionId) close();
        sources.set([]);
        return;
      }
      sources.set([
        {
          rootId,
          generation,
          sessionId,
          bindingId: stage.bindingId,
          targetId: target.id,
          revision: target.revision,
        },
      ]);
    },
    () => sources.set([]),
    undefined,
    'computer',
  );
  cleanup(close);
  const unavailable = () => {
    close();
    sources.set([]);
    expired.set(true);
  };
  return (
    <>
      <If when={expired()}>
        <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
          {tr('Computer preview')} · {tr('Unavailable')}
        </Text>
      </If>
      <Each
        of={sources()}
        key={(source) => JSON.stringify([source.bindingId, source.targetId, source.revision])}
      >
        {(source) => <Viewer source={source()} onUnavailable={unavailable} />}
      </Each>
    </>
  );
}

function Viewer(props: { source: Source; onUnavailable(): void }) {
  const state = signal<'closed' | 'loading' | 'small' | 'large'>('closed');
  const open = () => state() !== 'closed';
  const large = () => state() === 'large';
  const placeholder = signal(false);
  effect(() => {
    placeholder.set(false);
    if (state() !== 'loading') return;
    const timer = setTimeout(() => placeholder.set(true), 150);
    cleanup(() => clearTimeout(timer));
  });
  const label = () => (open() ? tr('Close') : tr('Computer preview'));
  return (
    <View style={{ gap: 4, alignItems: 'flex-start' }}>
      <Button
        accessibilityLabel={open() ? tr('Computer preview') + ' · ' + label() : label()}
        onPress={() => state.set(open() ? 'closed' : 'loading')}
        style={{
          minHeight: spacing.rowMinHeight,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          paddingHorizontal: 10,
          borderRadius: spacing.controlRadius,
          backgroundColor: token('inline-card'),
        }}
      >
        <Icon name={open() ? 'close' : 'photo'} size={16} color={token('primary')} />
        <Text style={{ ...type.footnote, color: token('primary') }}>{label()}</Text>
      </Button>
      <If when={open()}>
        <Button
          accessibilityLabel={
            tr('Computer preview') + ' · ' + (large() ? tr('Show less') : tr('Show more'))
          }
          disabled={state() === 'loading'}
          onPress={() => state.set(large() ? 'small' : 'large')}
          style={{
            width: large() ? '100%' : 180,
            maxWidth: '100%',
            height: large() ? Math.min(360, windowSize().height * 0.4) : 112,
            borderRadius: spacing.controlRadius,
            overflow: 'hidden',
            backgroundColor: token('inline-card'),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <LiveFrame
            source={props.source}
            style={{
              position: 'absolute',
              top: 0,
              left: 0,
              bottom: 0,
              right: 0,
              pointerEvents: 'none',
            }}
            onReady={() => state.set('small')}
            onUnavailable={props.onUnavailable}
          />
          <If when={placeholder()}>
            <Text style={{ ...type.footnote, color: token('foreground') }}>{tr('Loading…')}</Text>
          </If>
        </Button>
      </If>
    </View>
  );
}
