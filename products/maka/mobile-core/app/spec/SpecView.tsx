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

import { computed, platform, signal, Text, token, View } from 'nsh';
import type { TextViewProps } from 'nsh/base';
import {
  SpecRenderer,
  type SpecComponentRegistry,
  type SpecPresentation,
} from '../../../workbench/app/spec/runtime';
import { SpecSession } from '../../../workbench/app/spec/session';
import type { SpecComponentName } from '../../../workbench/app/spec/names';
import { ChatMarkdown, Markdown } from '../CodeBlockModal';
import { tr } from '../locale';
import { spacing, type } from '../theme/tokens';
import { ActionButton } from '../ui/ActionButton';
import { charts } from './charts';
import { forms } from './forms';
import { data } from './data';
import { overlays } from './overlays';
import { layout } from './layout';
import { num, str } from './values';

export const specExtensions =
  platform.os === 'ios' ? [{ name: 'spec', language: 'spec' }] : undefined;

const presentation: SpecPresentation = {
  confirm: (details, accept, cancel) => (
    <View
      style={{
        gap: 8,
        padding: 12,
        backgroundColor: token('inline-card'),
        borderRadius: spacing.groupRadius,
      }}
    >
      <Text style={{ ...type.headline, color: token('foreground') }}>{details().title}</Text>
      <Text style={{ ...type.body, color: token('foreground') }}>{details().message}</Text>
      <ActionButton
        title={details().confirmLabel ?? tr('Confirm')}
        variant={details().variant === 'danger' ? 'destructive' : 'primary'}
        onPress={accept}
      />
      <ActionButton
        title={details().cancelLabel ?? tr('Cancel')}
        variant="quiet"
        onPress={cancel}
      />
    </View>
  ),
  problem: (reason, retry) => (
    <View>
      <Text style={{ ...type.footnote, color: token('destructive') }}>{reason}</Text>
      <ActionButton title={tr('Retry')} variant="quiet" onPress={retry} />
    </View>
  ),
};

export function SpecView(props: {
  source: string;
  streaming: boolean;
  onLink: (url: string) => void;
  renderImage: TextViewProps['renderImage'];
}) {
  const session = new SpecSession();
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
  } satisfies Record<SpecComponentName, SpecComponentRegistry[string]>;
  return (
    <View style={{ width: '100%', minWidth: 0, gap: 6 }}>
      <If when={!!spec()}>
        <SpecRenderer
          session={session}
          spec={() => spec()!}
          registry={registry}
          presentation={presentation}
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
            <ActionButton
              title={sourceShown() ? tr('Hide spec source') : tr('Show spec source')}
              variant="quiet"
              compact
              minHeight={spacing.rowMinHeight}
              onPress={() => sourceShown.set(!sourceShown())}
            />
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
