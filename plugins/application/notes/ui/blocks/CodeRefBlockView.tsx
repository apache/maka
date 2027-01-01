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

import { cleanup, effect, signal, Text, View } from 'nsh';
import { Input, type RichNodeViewProps } from 'nsh/base';
import type { Host } from '../../../../../products/maka/workbench/app/host';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  lookRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

export interface CodeRefCallbacks {
  host: Host;
  sessionId: string | null;
  openCodeLink(target: string): void;
  quoteCode(info: { path: string; startLine: number; endLine: number; snippet: string }): void;
}

function encodeWorkspacePath(relativePath: string): string {
  const bytes = new TextEncoder().encode(relativePath);
  let binary = '';
  for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
  return btoa(binary);
}

export function createCodeRefBlockView(callbacks: CodeRefCallbacks) {
  return function CodeRefBlockView(props: RichNodeViewProps) {
    const pathDraft = signal('');
    const snippet = signal<string | null>(null);
    const loadState = signal<'idle' | 'loading' | 'ready' | 'missing'>('idle');
    let alive = true;
    cleanup(() => {
      alive = false;
    });

    const filePath = () => (typeof props.node.attrs.path === 'string' ? props.node.attrs.path : '');
    const startLine = () =>
      typeof props.node.attrs.startLine === 'number' && props.node.attrs.startLine > 0
        ? props.node.attrs.startLine
        : 1;
    const endLine = () =>
      typeof props.node.attrs.endLine === 'number' && props.node.attrs.endLine >= startLine()
        ? props.node.attrs.endLine
        : startLine() + 24;

    const commitPath = () => {
      const raw = pathDraft().trim();
      if (!raw) return;
      const match = /^(.+?)(?::(\d+)(?:-(\d+))?)?$/.exec(raw);
      const path = match?.[1]?.trim() || raw;
      const s = match?.[2] ? Number(match[2]) : 1;
      const e = match?.[3] ? Number(match[3]) : s + 24;
      props.updateAttributes({ path, startLine: s, endLine: e });
      pathDraft.set('');
    };

    effect(() => {
      const p = filePath();
      const s = startLine();
      const e = endLine();
      const sid = callbacks.sessionId;
      if (!p || !sid) {
        snippet.set(null);
        loadState.set('idle');
        return;
      }
      loadState.set('loading');
      void (async () => {
        try {
          const sub = await callbacks.host.readFile({
            sessionId: sid,
            path: { bytesBase64: encodeWorkspacePath(p) },
          });
          try {
            const view = await sub.readFile();
            if (!alive) return;
            if (view.kind === 'text') {
              const allLines = view.rows.originalText().split(/\r?\n/);
              const slice = allLines.slice(Math.max(0, s - 1), Math.min(allLines.length, e));
              const numbered = slice
                .map((line, idx) => `${String(s + idx).padStart(3, ' ')} | ${line}`)
                .join('\n');
              snippet.set(numbered);
              loadState.set('ready');
            } else {
              snippet.set(null);
              loadState.set('missing');
            }
          } finally {
            await sub.close().catch(() => undefined);
          }
        } catch {
          if (alive) {
            snippet.set(null);
            loadState.set('missing');
          }
        }
      })();
    });

    const theme = () => useResolvedTheme();
    const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
    const caption = () => ({
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme().terminal ? 16 : 20,
    });

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: r(12),
          borderWidth: theme().geometry.lineWidth,
          borderColor: props.selected ? theme().colors.accent : theme().colors.lineSoft,
          backgroundColor: theme().surfaces.group.background,
          overflow: 'hidden',
        }}
      >
        <If
          when={filePath().length > 0}
          else={
            <View style={{ padding: 12, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Icon name="code" size={14} color={theme().surfaces.group.foregrounds.muted} />
              <Input
                value={pathDraft()}
                onChange={({ value }) => pathDraft.set(value)}
                onSubmit={commitPath}
                placeholder={tr('Workspace path (e.g. src/main.rs:1-30)…')}
                style={{
                  ...caption(),
                  flex: 1,
                  minWidth: 0,
                  color: theme().surfaces.group.foregrounds.text,
                }}
              />
              <Button
                emphasis="subtle"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Link code snippet')}
                onPress={commitPath}
                style={{
                  minHeight: 0,
                  height: 28,
                  paddingHorizontal: 10,
                  paddingVertical: 0,
                  borderRadius: r(8),
                  justifyContent: 'center',
                }}
              >
                <Text
                  style={{
                    ...caption(),
                    color: theme().surfaces.group.foregrounds.text,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  {tr('Link')}
                </Text>
              </Button>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Remove code ref')}
                onPress={() => props.deleteNode()}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 28,
                  height: 28,
                  borderRadius: r(8),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="trash" size={14} color={theme().surfaces.group.foregrounds.muted} />
              </Button>
            </View>
          }
        >
          <View>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                paddingHorizontal: 10,
                paddingVertical: 6,
                gap: 6,
                borderBottomWidth: theme().geometry.lineWidth,
                borderBottomColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.inline.background,
              }}
            >
              <Icon name="code" size={13} color={theme().surfaces.inline.foregrounds.accentText} />
              <Button
                emphasis="bare"
                surface="group"
                accessibilityLabel={tr('Open {path}', { path: filePath() })}
                tooltip={<Tooltip content={tr('Open in Files tab')} />}
                onPress={() => callbacks.openCodeLink(`${filePath()}:${startLine()}-${endLine()}`)}
                style={{
                  flex: 1,
                  minWidth: 0,
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-start',
                  gap: 6,
                }}
              >
                <Text
                  style={[
                    {
                      ...caption(),
                      color: theme().surfaces.inline.foregrounds.text,
                      fontWeight: FONT_WEIGHTS.medium,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {filePath()}
                </Text>
                <Text style={{ ...caption(), color: theme().surfaces.inline.foregrounds.muted }}>
                  {`L${startLine()}-${endLine()}`}
                </Text>
              </Button>
              <If when={snippet() !== null}>
                <Button
                  emphasis="quiet"
                  surface="group"
                  size="sm"
                  accessibilityLabel={tr('Quote snippet to Session')}
                  tooltip={<Tooltip content={tr('Quote snippet to Session')} />}
                  onPress={() =>
                    callbacks.quoteCode({
                      path: filePath(),
                      startLine: startLine(),
                      endLine: endLine(),
                      snippet: snippet()!,
                    })
                  }
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 24,
                    height: 24,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon
                    name="ask"
                    size={13}
                    color={theme().surfaces.inline.foregrounds.accentText}
                  />
                </Button>
              </If>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Remove code ref')}
                onPress={() => props.deleteNode()}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  width: 24,
                  height: 24,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="trash" size={13} color={theme().surfaces.inline.foregrounds.muted} />
              </Button>
            </View>
            <View style={{ padding: 10 }}>
              <If
                when={snippet() !== null}
                else={
                  <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.muted }}>
                    {loadState() === 'loading'
                      ? tr('Loading source…')
                      : tr('Source unavailable in this workspace.')}
                  </Text>
                }
              >
                <Text
                  style={{
                    ...caption(),
                    fontFamily: 'monospace',
                    color: theme().surfaces.group.foregrounds.secondary,
                  }}
                >
                  {snippet()!}
                </Text>
              </If>
            </View>
          </View>
        </If>
      </View>
    );
  };
}
