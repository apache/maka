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

import { cleanup, computed, platform, Scroll, signal, Text, token, View } from 'nsh';
import { Sheet, type TextViewProps } from 'nsh/base';
import {
  SpecRenderer,
  type SpecComponentRegistry,
  type SpecPresentation,
} from '../../../workbench/app/spec/runtime';
import { SpecSession } from '../../../workbench/app/spec/session';
import type { SpecComponentName } from '../../../workbench/app/spec/names';
import {
  renderBeforeAfter,
  renderExecutionSteps,
  renderFlowDiagram,
  renderSequenceTrace,
  renderWaterfallSpans,
} from '../../../workbench/app/spec/engineering.tsx';
import { ChatMarkdown, Markdown } from '../CodeBlockModal';
import { tr } from '../locale';
import { spacing, type } from '../theme/tokens';
import { ActionButton } from '../ui/ActionButton';
import { Button } from '../ui/Button';
import { sheetInsets, SheetHeader } from '../ui/SheetHeader';
import { charts } from './charts';
import { forms, hasLocalEdits } from './forms';
import { data } from './data';
import { overlays } from './overlays';
import { layout } from './layout';
import { num, str } from './values';

export const specExtensions =
  platform.os === 'ios' ? [{ name: 'spec', language: 'spec' }] : undefined;

const presentation: SpecPresentation = {
  confirm: (details, accept, cancel) => {
    const layout = sheetInsets();
    return (
      <Sheet
        open
        accessibilityLabel={details().title}
        detents={['medium', 'large']}
        closeOnSwipe
        onOpenChange={({ open }) => {
          if (!open) cancel();
        }}
        backdropStyle={{ backgroundColor: token('scrim') }}
        popupStyle={{
          backgroundColor: token('grouped-bg'),
          ...layout.extraGutters(),
          ...layout.keyboardBounds(),
        }}
      >
        <SheetHeader
          title={details().title}
          action={details().cancelLabel ?? tr('Cancel')}
          onPress={cancel}
        />
        <Scroll
          style={{ flexShrink: 1, minHeight: 0 }}
          contentStyle={{
            paddingHorizontal: spacing.pageX,
            paddingBottom: layout.bottomPadding(),
            gap: 16,
          }}
        >
          <Text style={{ ...type.body, color: token('foreground') }}>{details().message}</Text>
          <ActionButton
            title={details().confirmLabel ?? tr('Confirm')}
            variant={details().variant === 'danger' ? 'destructiveFilled' : 'primary'}
            onPress={accept}
          />
        </Scroll>
      </Sheet>
    );
  },
  problem: (reason, retry) => (
    <View>
      <Text style={{ ...type.footnote, color: token('destructive') }}>{reason}</Text>
      <ActionButton title={tr('Retry')} variant="quiet" onPress={retry} />
    </View>
  ),
};

// Owned by one open chat. Keep edited cards across the footer/history handoff
// and List recycling, without retaining every parsed interface in a long chat.
export function createSpecSessions() {
  const mounted = new Map<string, { session: SpecSession; users: number }>();
  const edits = new Map<string, SpecSession>();
  return (id: string) => {
    const entry = mounted.get(id) ?? { session: edits.get(id) ?? new SpecSession(), users: 0 };
    edits.delete(id);
    mounted.set(id, entry);
    entry.users++;
    cleanup(() => {
      if (--entry.users) return;
      mounted.delete(id);
      if (!entry.session.hasEdits && !hasLocalEdits(entry.session)) return;
      edits.set(id, entry.session);
      if (edits.size > 32) edits.delete(edits.keys().next().value!);
    });
    return entry.session;
  };
}

export function SpecView(props: {
  copyOwner: string;
  session: SpecSession;
  source: string;
  streaming: boolean;
  onLink: (url: string) => void;
  renderImage: TextViewProps['renderImage'];
}) {
  const session = props.session;
  const frame = computed(() => session.ingest(props.source, props.streaming));
  const spec = () => {
    const f = frame();
    return f.kind === 'ready' ? f.spec : undefined;
  };
  const error = () => {
    const f = frame();
    return f.kind === 'error' ? f.reason : undefined;
  };
  const sourceShown = signal(false);
  const registry = {
    ...layout,
    ...data,
    ...forms,
    ...charts,
    ...overlays,
    Link: ({ props: p }) => (
      <ActionButton
        variant="quiet"
        title={str(p().label, str(p().href))}
        onPress={() => props.onLink(str(p().href))}
      />
    ),
    Markdown: ({ props: p }) => (
      <ChatMarkdown
        copyOwner={props.copyOwner}
        markdown={str(p().content)}
        onLinkPress={({ url }) => props.onLink(url)}
        renderImage={props.renderImage}
      />
    ),
    Image: ({ props: p }) => (
      <Markdown
        document={{
          blocks: [
            {
              type: 'paragraph',
              content: [
                {
                  type: 'image',
                  src: str(p().src),
                  alt: str(p().alt),
                  width: num(p().width) || undefined,
                  height: num(p().height) || undefined,
                },
              ],
            },
          ],
        }}
        renderImage={props.renderImage}
      />
    ),
    CodeBlock: ({ props: p }) => (
      <Markdown
        document={{
          blocks: [{ type: 'codeBlock', language: str(p().language), code: str(p().code) }],
        }}
      />
    ),
    FlowDiagram: renderFlowDiagram,
    SequenceTrace: renderSequenceTrace,
    BeforeAfter: renderBeforeAfter,
    WaterfallSpans: renderWaterfallSpans,
    ExecutionSteps: renderExecutionSteps,
  } satisfies Record<SpecComponentName, SpecComponentRegistry[string]>;
  return (
    <View style={{ width: '100%', minWidth: 0, gap: 6 }}>
      <If when={!!spec()}>
        <SpecRenderer
          session={session}
          spec={() => spec()!}
          registry={registry}
          presentation={presentation}
          openLink={async (target) => {
            props.onLink(target);
          }}
        />
      </If>
      <If when={error()}>
        {(reason) => (
          <View style={{ gap: 4 }}>
            <Text style={{ ...type.bodyMedium, color: token('foreground') }}>
              {tr('Could not display this interface.')}
            </Text>
            <Text style={{ ...type.footnote, color: token('muted-foreground') }}>{reason()}</Text>
          </View>
        )}
      </If>
      <If
        when={frame().kind === 'loading'}
        else={
          <View style={{ alignItems: 'flex-end' }}>
            <Button
              accessibilityLabel={sourceShown() ? tr('Hide spec source') : tr('Show spec source')}
              style={{
                minHeight: spacing.rowMinHeight,
                minWidth: spacing.rowMinHeight,
                justifyContent: 'center',
              }}
              onPress={() => sourceShown.set(!sourceShown())}
            >
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {sourceShown() ? tr('Hide spec source') : tr('Show spec source')}
              </Text>
            </Button>
          </View>
        }
      >
        <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
          {tr('Rendering interface…')}
        </Text>
      </If>
      <If when={sourceShown()}>
        <Markdown
          document={{ blocks: [{ type: 'codeBlock', language: 'json', code: props.source }] }}
        />
      </If>
    </View>
  );
}
