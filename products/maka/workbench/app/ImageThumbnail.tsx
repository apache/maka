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
  Button,
  FONT_SIZES,
  lookRadius,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveSurfaceStatusForeground,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';
import { createText } from './text';
import { cleanup, effect, inputAction, platform, signal, Text, View, Image } from 'nsh';
import { windowSize } from 'nsh';
import type { ViewRef } from 'nsh';
import { useHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import type {
  AgentToolImageRead,
  AgentAttachmentImageRead,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { BodyImageGallerySession } from './bodyImageGallery';

export type PreviewSource =
  | { kind: 'tool-image'; read: AgentToolImageRead }
  | { kind: 'attachment-image'; read: AgentAttachmentImageRead };
export type ImagePreview = {
  source: PreviewSource;
  uri: string;
  width: number;
  height: number;
  title?: string;
  restoreFocus?(): boolean;
  resolveGallery?(): BodyImageGallerySession | null;
};

/** The largest a hovered image is drawn; its bubble carries it whole. */
const HOVER_MAX = { width: 480, height: 320 };

export function ImageThumbnail(props: {
  source: PreviewSource;
  uri: string;
  compact?: boolean;
  /** A thumbnail small enough for a one-line row; failures show in its tooltip. */
  mini?: boolean;
  box?: { width: number; height: number };
  title?: string;
  label?: string;
  tooltip?: string;
  preview(image: ImagePreview): void;
}) {
  const host = useHost();
  const source = props.source;
  const uri = props.uri;
  const small = props.compact || props.mini;
  const box = props.box ?? (props.mini ? { width: 32, height: 24 } : { width: 64, height: 64 });
  const action = Object.freeze({ sessionId: source.read.sessionId, uri });
  const needsAsyncResolve =
    typeof host.resolveImageUri === 'function' &&
    (uri.startsWith('asset:/tool-image/') || uri.startsWith('asset:/attachment-image/'));
  const resolvedUri = signal<string | null>(needsAsyncResolve ? null : uri);
  const size = signal<{ width: number; height: number } | null>(null);
  const error = createText();
  const attempt = signal(0);
  let alive = true;
  let button: ViewRef | undefined;
  cleanup(() => {
    alive = false;
  });
  if (needsAsyncResolve) {
    effect(() => {
      const currentAttempt = attempt();
      resolvedUri.set(null);
      void host.resolveImageUri!(uri)
        .then((next) => {
          if (alive && attempt() === currentAttempt) resolvedUri.set(next);
        })
        .catch((reason) => {
          if (alive && attempt() === currentAttempt) {
            size.set(null);
            error.set(reason instanceof Error ? reason.message : String(reason));
          }
        });
    });
  }
  const owns = (selected: typeof action) =>
    selected.sessionId === action.sessionId && selected.uri === action.uri;
  const preview = (selected: typeof action) => {
    const originalButton = button;
    if (alive && owns(selected) && size())
      props.preview({
        source,
        uri,
        ...size()!,
        ...(props.title ? { title: props.title } : {}),
        restoreFocus: () => {
          if (!alive || !size() || !originalButton || button !== originalButton) return false;
          originalButton.focus();
          return true;
        },
      });
  };
  // Hovering a mini thumbnail floats a larger copy; pressing it still opens the viewer.
  const hoverSize = () => {
    const value = size();
    if (!value) return { width: 0, height: 0 };
    const scale = Math.min(1, HOVER_MAX.width / value.width, HOVER_MAX.height / value.height);
    return { width: Math.round(value.width * scale), height: Math.round(value.height * scale) };
  };
  const caption = () =>
    size()
      ? `${size()!.width} × ${size()!.height}`
      : error()
        ? tr('Image unavailable')
        : tr('Loading image…');
  const retry = (selected: typeof action) => {
    if (!alive || !owns(selected) || !error()) return;
    size.set(null);
    error.set('');
    attempt.set(attempt() + 1);
  };
  return (
    <View
      style={
        small
          ? { flexDirection: 'row', alignItems: 'flex-start', gap: 8, flexShrink: 0 }
          : { gap: 16 }
      }
    >
      <Button
        emphasis="bare"
        ref={(node) => {
          button = node;
        }}
        accessibilityLabel={props.label ?? tr('Open image preview')}
        tooltip={
          props.mini ? (
            <Tooltip
              rich
              disabled={!size() && !error()}
              style={{
                padding: 4,
                gap: 4,
                maxWidth: HOVER_MAX.width + 8,
              }}
              content={
                <View style={{ gap: 4 }}>
                  <If when={size() && resolvedUri()}>
                    <Image
                      src={resolvedUri()!}
                      style={[{ ...hoverSize() }, { objectFit: 'contain' }]}
                    />
                  </If>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.small,
                      lineHeight: 16,
                      color: useResolvedTheme().surfaces.floating.foregrounds.text,
                      numberOfLines: 4,
                    }}
                  >
                    {caption()}
                  </Text>
                </View>
              }
            />
          ) : (
            <Tooltip
              content={
                small
                  ? `${props.tooltip ?? props.label ?? tr('Open image preview')}\n${
                      size()
                        ? `${size()!.width} × ${size()!.height}`
                        : error()
                          ? tr('Image unavailable')
                          : tr('Loading image…')
                    }`
                  : undefined
              }
            />
          )
        }
        disabled={!size()}
        onPress={inputAction(preview, action)}
        style={
          small
            ? {
                ...box,
                paddingHorizontal: 0,
                paddingVertical: 0,
                flexShrink: 0,
                backgroundColor: useResolvedTheme().surfaces.group.background,
                borderWidth: useResolvedTheme().geometry.lineWidth,
                borderColor: useResolvedTheme().colors.lineSoft,
                borderRadius: useResolvedTheme().terminal
                  ? 0
                  : lookRadius(useResolvedTheme().look, props.mini && !props.box ? 4 : 10),
                overflow: 'hidden',
              }
            : {
                flexDirection: 'column',
                alignItems: 'flex-start',
                justifyContent: 'flex-start',
                alignSelf: 'flex-start',
                maxWidth: '100%',
                backgroundColor: useResolvedTheme().surfaces.group.background,
                padding: 8,
                gap: 8,
              }
        }
        hoverStyle={
          small
            ? { borderColor: useResolvedTheme().surfaces.panel.foregrounds.secondary }
            : { backgroundColor: useResolvedTheme().surfaces.group.states.hover }
        }
        activeStyle={
          small
            ? { borderColor: useResolvedTheme().surfaces.panel.foregrounds.text, opacity: 0.9 }
            : { backgroundColor: useResolvedTheme().surfaces.group.states.press }
        }
        focusStyle={
          small
            ? { borderColor: useResolvedTheme().colors.accent }
            : resolveFocusRingStyle(useResolvedTheme())
        }
      >
        <If when={!small}>
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: useResolvedTheme().terminal ? 16 : 20,
              color: size()
                ? useResolvedTheme().surfaces.group.foregrounds.accentText
                : useResolvedTheme().surfaces.group.foregrounds.muted,
            }}
          >
            {size()
              ? tr('Open image · {width} × {height}', {
                  width: String(size()!.width),
                  height: String(size()!.height),
                })
              : error()
                ? tr('Image unavailable')
                : tr('Loading image…')}
          </Text>
        </If>
        <Each
          of={resolvedUri() ? [{ attempt: attempt(), src: resolvedUri()! }] : []}
          key={(item) => item.attempt}
        >
          {(item) => (
            <Image
              src={item().src}
              onLoad={({ size: dimensions }) => {
                if (alive) size.set(dimensions);
              }}
              onError={(reason) => {
                if (alive) {
                  size.set(null);
                  error.set(reason.message);
                }
              }}
              style={[
                {
                  width: small ? box.width : 320,
                  maxWidth: '100%',
                  height: small
                    ? box.height
                    : Math.max(64, Math.min(192, Math.floor(windowSize().height / 48) * 16)),
                },
                { objectFit: small ? 'cover' : 'contain' },
              ]}
            />
          )}
        </Each>
        <If when={small && !size()}>
          <View
            style={[
              {
                position: 'absolute',
                top: 0,
                left: 0,
                ...box,
                alignItems: 'center',
                justifyContent: 'center',
              },
              { pointerEvents: 'none' },
            ]}
          >
            <Icon
              name="image"
              color={
                error()
                  ? resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger')
                  : useResolvedTheme().surfaces.group.foregrounds.muted
              }
            />
          </View>
        </If>
      </Button>
      <If when={!props.mini && error()}>
        <View
          style={{
            width: props.compact ? 240 : undefined,
            maxWidth: '100%',
            gap: props.compact ? 8 : 16,
          }}
        >
          <If when={props.compact}>
            <Text
              style={[
                {
                  fontSize: FONT_SIZES.secondary,
                  lineHeight: useResolvedTheme().terminal ? 16 : 20,
                  color: useResolvedTheme().surfaces.panel.foregrounds.text,
                },
                { userSelect: 'text' },
              ]}
            >
              {props.tooltip ?? props.label ?? tr('Image')}
            </Text>
            <Text
              style={{
                fontSize: FONT_SIZES.secondary,
                lineHeight: useResolvedTheme().terminal ? 16 : 20,
                color: resolveSurfaceStatusForeground(useResolvedTheme(), 'panel', 'danger'),
              }}
            >
              {tr('Image unavailable')}
            </Text>
          </If>
          <Text
            style={[
              { color: resolveSurfaceStatusForeground(useResolvedTheme(), 'panel', 'danger') },
              { userSelect: 'text' },
            ]}
          >
            {error()}
          </Text>
          <Button
            emphasis="default"
            onPress={inputAction(retry, action)}
            style={resolveControlStyle(useResolvedTheme(), {
              touch: platform.idiom === 'phone' || platform.idiom === 'pad',
            })}
            focusStyle={resolveFocusRingStyle(useResolvedTheme())}
          >
            <Text style={{ color: useResolvedTheme().surfaces.panel.foregrounds.accentText }}>
              {tr('Retry image')}
            </Text>
          </Button>
        </View>
      </If>
    </View>
  );
}
