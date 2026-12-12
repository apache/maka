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
  lifecycle,
  nativeComponent,
  network,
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

export function ComputerPreview(props: { run: RunTarget }) {
  const runs = computed(() => (lifecycle() === 'active' && network().online ? [props.run] : []));
  return (
    <Each
      of={runs()}
      key={(run) => JSON.stringify([run.rootId, run.generation, run.sessionId, run.runId])}
    >
      {(run) => <PreviewAction run={run()} />}
    </Each>
  );
}

function PreviewAction(props: { run: RunTarget }) {
  const open = signal(false);
  return (
    <>
      <Button
        accessibilityLabel={
          open() ? tr('Computer preview') + ' · ' + tr('Close') : tr('Computer preview')
        }
        hitSlop={{ top: 6, bottom: 6 }}
        onPress={() => open.update((value) => !value)}
        style={{
          position: 'absolute',
          right: 0,
          top: 0,
          height: 32,
          width: spacing.rowMinHeight,
          alignItems: 'center',
          justifyContent: 'center',
          borderRadius: spacing.controlRadius,
        }}
      >
        <Icon name={open() ? 'close' : 'laptop'} size={18} color={token('muted-foreground')} />
      </Button>
      <If when={open()}>
        <Stage run={props.run} />
      </If>
    </>
  );
}

function Stage(props: { run: RunTarget }) {
  const { rootId, generation, sessionId } = props.run;
  const state = signal<'waiting' | 'unavailable' | 'ended' | Source>('waiting');
  const source = () => {
    const value = state();
    return typeof value === 'object' ? value : null;
  };
  // A wake must not re-arm a preview. Only a new tap may create another watch.
  const stop = watchHost<ComputerStageSnapshot>(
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
        finish();
        return;
      }

      const current = source();
      if (!current) {
        state.set({
          rootId,
          generation,
          sessionId,
          bindingId: stage.bindingId,
          targetId: target.id,
          revision: target.revision,
        });
      } else if (
        current.bindingId !== stage.bindingId ||
        current.targetId !== target.id ||
        current.revision !== target.revision
      ) {
        finish();
      }
    },
    finish,
    undefined,
    'computer',
  );
  function finish() {
    stop();
    state.set(source() ? 'ended' : 'unavailable');
  }
  cleanup(stop);

  const placeholder = signal(false);
  const timer = setTimeout(() => placeholder.set(true), 150);
  cleanup(() => clearTimeout(timer));
  return (
    <View style={{ marginTop: 6, alignItems: 'flex-start' }}>
      <If when={state() === 'waiting' && placeholder()}>
        <Text style={{ ...type.footnote, color: token('muted-foreground') }}>{tr('Loading…')}</Text>
      </If>
      <If when={state() === 'ended' || state() === 'unavailable'}>
        <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
          {state() === 'ended'
            ? tr('Computer preview ended')
            : tr('Computer preview') + ' · ' + tr('Unavailable')}
        </Text>
      </If>
      <If when={source()}>
        {(frame) => <Viewer source={frame()} placeholder={placeholder()} onUnavailable={finish} />}
      </If>
    </View>
  );
}

function Viewer(props: { source: Source; placeholder: boolean; onUnavailable(): void }) {
  const state = signal<'loading' | 'small' | 'large'>('loading');
  const large = () => state() === 'large';
  return (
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
      <If when={state() === 'loading' && props.placeholder}>
        <Text style={{ ...type.footnote, color: token('foreground') }}>{tr('Loading…')}</Text>
      </If>
    </Button>
  );
}
