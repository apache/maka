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
  createAnimatedValue,
  nativeComponent,
  platform,
  reduceMotion,
  signal,
  Text,
  token,
  View,
} from 'nsh';
import { Dialog, MenuButton, type MenuButtonItem } from 'nsh/base';
import type { ComputerStageSnapshot } from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { watchHost } from '../../bridge';
import { tr } from '../../locale';
import type { RunTarget } from '../../state/chat';
import { hapticSelection } from '../../state/preferences';
import { spacing, type } from '../../theme/tokens';
import { Button, Icon } from '../../ui';
import {
  type Live,
  nextPreviewTarget,
  selectPreviewTarget,
  targetKey,
} from './computerPreviewTarget';

type Size = { width: number; height: number };
type Preview = { run: RunTarget; close(): void };
type Source = Omit<RunTarget, 'runId'> & {
  viewerId: number;
  stageId: string;
  bindingId: string;
  targetId: string;
  revision: number;
};

const LiveFrame = nativeComponent<{ source: Source }, { ready: {}; stale: {}; unavailable: {} }>(
  'MakaComputerFrame',
  { props: ['source'], events: ['ready', 'stale', 'unavailable'] },
);

const FrameMirror = nativeComponent<{ viewerId: number }, {}>('MakaComputerMirror', {
  props: ['viewerId'],
});

let watchId = 0;
let viewerId = 0;

export function ComputerPreview(props: Preview) {
  const space = signal<Size | null>(null);
  return (
    <View
      style={{ flex: 1, pointerEvents: 'box-none' }}
      onLayout={({ bounds: { size } }) => {
        if (size.width < 132 || size.height < 88) return props.close();
        space.set(size);
      }}
    >
      <If when={space()}>
        {(size) => <Stage run={props.run} close={props.close} space={size()} />}
      </If>
    </View>
  );
}

function Stage(props: Preview & { space: Size }) {
  const { rootId, generation, sessionId } = props.run;
  const state = signal<'waiting' | 'unavailable' | 'ended' | Live>('waiting');
  const live = () => {
    const value = state();
    return typeof value === 'object' ? value : null;
  };
  const stageId = 'computer:' + ++watchId;
  const stop = watchHost<ComputerStageSnapshot>(
    rootId,
    generation,
    stageId,
    'watchStage',
    { sessionId },
    (stage) => {
      const prev = live();
      if (
        stage.sessionId !== sessionId ||
        !stage.bindingId ||
        (prev && prev.stage.bindingId !== stage.bindingId)
      ) {
        finish();
        return;
      }
      if (prev && stage.revision < prev.stage.revision) return;
      const next = nextPreviewTarget(prev, stage);
      if (!next) return finish();
      state.set(next);
    },
    finish,
    undefined,
    'computer',
  );
  function finish() {
    stop();
    state.set(live() ? 'ended' : 'unavailable');
  }
  cleanup(stop);

  const large = signal(false);
  const menu = computed((): MenuButtonItem[] => {
    const current = live();
    if (!current) return [];
    const { stage, target, mode } = current;
    const targets = stage.targets.map((t) => ({
      id: targetKey(t),
      icon: t.kind === 'browser' ? 'globe' : 'macwindow',
      label: t.title,
      checked: t.id === target.id,
    }));
    return [
      ...(platform.os === 'ios'
        ? [{ id: 'targets', label: '', inline: true, items: targets }]
        : targets),
      ...(mode !== 'pinned'
        ? [{ id: 'pin:' + targetKey(target), label: tr('Pin'), icon: 'pin' }]
        : []),
      ...(mode !== 'follow' ? [{ id: 'follow', label: tr('Follow agent'), icon: 'play' }] : []),
      {
        id: 'resize',
        label: large() ? tr('Show less') : tr('Show more'),
        icon: large() ? 'arrow.down.right.and.arrow.up.left' : 'arrow.up.left.and.arrow.down.right',
      },
      { id: 'hide', label: tr('Hide computer preview'), icon: 'eye.slash' },
    ];
  });
  const select = (id: string) => {
    const current = live();
    if (!current) return;
    if (id === 'resize') {
      large.update((v) => !v);
      return;
    }
    if (id === 'hide') return props.close();
    const next = selectPreviewTarget(current, id);
    if (!next) return;
    state.set(next);
    hapticSelection();
  };

  const corner = signal({ right: true, bottom: false });
  const x = createAnimatedValue(0);
  const y = createAnimatedValue(0);
  const layout = computed(() => {
    const space = props.space;
    const small = Math.max(156, Math.min(210, space.width * 0.51));
    const width = large() ? space.width : Math.min(space.width, small);
    const height = Math.min(space.height, width * (large() ? 0.75 : 0.625));
    const dx = space.width - width;
    const dy = space.height - height;
    const left = corner().right ? dx : 0;
    const top = corner().bottom ? dy : 0;
    const clamp = (value: typeof x, origin: number, range: number) => {
      const limits = [-origin, range - origin];
      return range > 0 ? value.interpolate({ inputRange: limits, outputRange: limits }) : 0;
    };
    return { width, height, dx, dy, left, top, tx: clamp(x, left, dx), ty: clamp(y, top, dy) };
  });
  cleanup(() => {
    void x.stop();
    void y.stop();
  });
  return (
    <View
      testID="computer-preview"
      pan={{ x, y }}
      onPanEnd={({ cancelled, value, velocity }) => {
        const before = layout();
        const left = Math.max(0, Math.min(before.dx, before.left + (value?.x ?? 0)));
        const top = Math.max(0, Math.min(before.dy, before.top + (value?.y ?? 0)));
        if (!cancelled) {
          corner.set({
            right: before.dx ? left >= before.dx / 2 : corner().right,
            bottom: before.dy ? top >= before.dy / 2 : corner().bottom,
          });
        }
        if (reduceMotion()) {
          x.set(0);
          y.set(0);
        } else {
          x.set(left - layout().left);
          y.set(top - layout().top);
          void x.spring(0, { velocity: velocity.x });
          void y.spring(0, { velocity: velocity.y });
        }
      }}
      style={{
        position: 'absolute',
        left: layout().left,
        top: layout().top,
        width: layout().width,
        height: layout().height,
        translate: [layout().tx, layout().ty],
        borderRadius: spacing.controlRadius,
        backgroundColor: token('surface-elevated'),
        borderWidth: spacing.hairline,
        borderColor: token('separator'),
        overflow: 'hidden',
      }}
    >
      <Each of={live() ? [live()!] : []} key={(item) => targetKey(item.target)}>
        {(item) => {
          const { stage, target } = item();
          const source = {
            viewerId: ++viewerId,
            rootId,
            generation,
            sessionId,
            stageId,
            bindingId: stage.bindingId!,
            targetId: target.id,
            revision: target.revision,
          };
          return <Viewer source={source} />;
        }}
      </Each>
      <If when={!live()}>
        <View style={{ flex: 1, justifyContent: 'center', paddingLeft: 10, paddingRight: 44 }}>
          <If
            when={state() === 'waiting'}
            else={
              <Text
                accessibilityLabel={
                  state() === 'ended' ? tr('Computer preview ended') : tr('Unavailable')
                }
                style={{
                  ...type.footnote,
                  color: token('foreground'),
                  numberOfLines: 2,
                  textOverflow: 'ellipsis',
                }}
              >
                {state() === 'ended' ? tr('Computer preview ended') : tr('Unavailable')}
              </Text>
            }
          >
            <Loading />
          </If>
        </View>
      </If>
      <View style={{ position: 'absolute', right: 0, top: 0 }}>
        <If
          when={live()}
          else={
            <Button accessibilityLabel={tr('Close')} onPress={props.close} style={control}>
              <Icon name="close" size={18} color={token('foreground')} />
            </Button>
          }
        >
          <MenuButton
            accessibilityLabel={tr('Computer preview') + ' · ' + tr('More')}
            items={menu()}
            onSelect={({ id }) => select(id)}
            style={control}
          >
            <View
              style={{
                width: 28,
                height: 28,
                alignItems: 'center',
                justifyContent: 'center',
                backgroundColor: token('surface-elevated'),
                borderRadius: 14,
                borderWidth: spacing.hairline,
                borderColor: token('separator'),
              }}
            >
              <Icon
                name={live()?.mode === 'pinned' ? 'pin' : 'more'}
                size={16}
                color={token('foreground')}
              />
            </View>
          </MenuButton>
        </If>
      </View>
    </View>
  );
}

const control = {
  width: spacing.rowMinHeight,
  height: spacing.rowMinHeight,
  alignItems: 'center',
  justifyContent: 'center',
} as const;

function Loading() {
  const show = signal(false);
  const timer = setTimeout(() => show.set(true), 150);
  cleanup(() => clearTimeout(timer));
  return (
    <If when={show()}>
      <Text
        style={{
          ...type.footnote,
          color: token('muted-foreground'),
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {tr('Loading…')}
      </Text>
    </If>
  );
}

function Viewer(props: { source: Source }) {
  const open = signal(false);
  const zoomSource = 'computer-frame:' + props.source.viewerId;
  const status = signal<'waiting' | 'ready' | 'unavailable'>('waiting');
  let current = true;
  cleanup(() => {
    current = false;
  });
  return (
    <View sharedElement={zoomSource} style={{ flex: 1 }}>
      <Button
        accessibilityLabel={tr('View computer preview full screen')}
        disabled={status() !== 'ready'}
        onPress={() => open.set(true)}
        style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}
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
          onReady={() => {
            if (current) status.set('ready');
          }}
          onStale={() => {
            if (current) status.set('waiting');
          }}
          onUnavailable={() => {
            if (!current) return;
            open.set(false);
            status.set('unavailable');
          }}
        />
        <If when={status() !== 'ready'}>
          <If
            when={status() === 'unavailable'}
            else={
              <View style={{ paddingHorizontal: 44, maxWidth: '100%' }}>
                <Loading />
              </View>
            }
          >
            <Text
              style={{
                ...type.footnote,
                color: token('foreground'),
                paddingHorizontal: 44,
                numberOfLines: 2,
                textOverflow: 'ellipsis',
              }}
            >
              {tr('Unavailable')}
            </Text>
          </If>
        </If>
      </Button>
      <If when={open()}>
        <Dialog
          presentation="fullScreen"
          ios={{ zoomTransition: reduceMotion() ? undefined : zoomSource }}
          animation={reduceMotion() ? 'none' : 'fade'}
          closeOnSwipe
          closeOnEscape
          accessibilityLabel={tr('Computer preview')}
          statusBar={{ foreground: 'light' }}
          onOpenChange={({ open: visible }) => open.set(visible)}
          style={{ flex: 1, backgroundColor: token('image-viewer-bg') }}
        >
          <FrameMirror
            viewerId={props.source.viewerId}
            style={{ flex: 1, pointerEvents: 'none' }}
          />
          <If when={status() === 'waiting'}>
            <View
              style={{
                position: 'absolute',
                top: 0,
                bottom: 0,
                left: 0,
                right: 0,
                alignItems: 'center',
                justifyContent: 'center',
                pointerEvents: 'none',
              }}
            >
              <Text style={{ ...type.footnote, color: token('image-viewer-muted') }}>
                {tr('Loading…')}
              </Text>
            </View>
          </If>
          <View
            style={{
              position: 'absolute',
              top: 0,
              right: 0,
              paddingTop: 'calc(env(safe-area-inset-top) + 8px)',
              paddingRight: 'calc(env(safe-area-inset-right) + 12px)',
            }}
          >
            <Button
              accessibilityLabel={tr('Close')}
              onPress={() => open.set(false)}
              activeStyle={{ backgroundColor: token('image-viewer-pressed') }}
              style={{
                ...control,
                borderRadius: spacing.rowMinHeight / 2,
                backgroundColor: token('image-viewer-glass'),
              }}
            >
              <Icon name="close" size={19} color={token('image-viewer-foreground')} />
            </Button>
          </View>
        </Dialog>
      </If>
    </View>
  );
}
