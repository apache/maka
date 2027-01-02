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
  PluginSurface,
  Text,
  View,
  WebView,
  cleanup,
  signal,
  type Accessor,
  type JSX,
  type PluginSurfaceLimits,
  type PluginSurfaceRef,
  type ViewStyle,
  type WebViewRef,
} from 'nsh';
import {
  encodeHostToWebViewMessage,
  parseWebViewToHostEnvelope,
  type SpaceModelShareResult,
  type SpaceUiRuntime,
} from '../../../../packages/plugin-sdk/src/index.js';
import { isRoomModelShareRequest, type RoomModelShareRequest } from './roomSpacesCore';
import {
  Button,
  PILL,
  darkBackground,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

export type PluginSurfaceStatus = 'loading' | 'ready' | 'error';

export interface RoomPluginSurfaceProps {
  /** Stable space instance identifier inside the room (e.g. `"poker"`). */
  spaceId: string;
  mediaScope?: string;
  /** Human-readable label shown inside the host-owned trust capsule. */
  title: string;
  /** Optional package or capability tag displayed in the trust capsule. */
  trustBadge?: string;
  /** Subtle, non-blocking badge shown for non-built-in community plugins. */
  communityBadge?: string;
  /** Client UI runtime: `"nsh"` (default `<PluginSurface>`) or `"webview"` (`<WebView>`). */
  uiRuntime?: SpaceUiRuntime;
  /** Untrusted JS source code compiled locally inside the guest sandbox (NSH runtime). */
  source: string;
  /** Custom scheme URL (`maka-space://<spaceId>/<entry>`) for WebView runtime. */
  webUrl?: string;
  /** Pre-content-load bootstrap script injecting `window.SpaceBridge` for WebView runtime. */
  webBridgeScript?: string;
  /** Optional 64-hex SHA-256 digest (optional `sha256:` prefix); when non-empty, verified against `source` and used for local compilation caching. */
  contentHash?: string;
  /** Per-VM heap, stack, and CPU ceilings enforced by the NSH sandbox. */
  limits?: PluginSurfaceLimits;
  /** Ref forwarding `postMessage(json)` and `postBinary(Uint8Array)` to the NSH plugin. */
  surfaceRef?: PluginSurfaceRef | ((node: PluginSurfaceRef) => void);
  /** Ref forwarding `postMessage(string)` to the WebView plugin. */
  webViewRef?: WebViewRef | ((node: WebViewRef) => void);
  /** Invoked when a WebView plugin starts loading or reloading its document. */
  onLoadStart?: () => void;
  /** Invoked once the sandboxed plugin finishes loading its initial tree. */
  onReady?: () => void;
  /** Invoked when the plugin calls `SpaceBridge.postMessage(data)`. */
  onMessage?: (data: unknown) => void;
  onModelShare?: (request: RoomModelShareRequest) => Promise<SpaceModelShareResult>;
  /** Invoked when the plugin calls `SpaceBridge.postBinary(bytes)`. */
  onBinary?: (bytes: Uint8Array) => void;
  /** Invoked when the plugin fails verification, throws, or trips sandbox limits. */
  onError?: (message: string) => void;
  /** Host-owned escape action (leave/close/reset space); unreachable by plugin code. */
  onEscape?: () => void;
  /** Label for the escape control (defaults to `"Leave"`). */
  escapeLabel?: string;
  /** Optional trailing controls rendered inside the host-owned capsule bar. */
  capsuleActions?: JSX.Element;
  style?: ViewStyle;
  testID?: string;
}

function captureSurfaceRef<T extends object>(ref: T | ((node: T) => void) | undefined) {
  let current: T;
  if (typeof ref === 'object') current = ref;
  return {
    ref:
      typeof ref === 'object'
        ? ref
        : (node: T) => {
            current = node;
            ref?.(node);
          },
    node: () => current,
  };
}

/** Host-owned shell around `<PluginSurface>` with an unforgeable system escape
 * and trust capsule rendered as a sibling above the clipped plugin viewport. */
export function RoomPluginSurface(props: RoomPluginSurfaceProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const status = signal<PluginSurfaceStatus>('loading');
  const errorMessage = signal<string | null>(null);

  const surface = captureSurfaceRef(props.surfaceRef);
  const webView = captureSurfaceRef(props.webViewRef);
  let documentId = 0;
  cleanup(() => {
    documentId++;
  });

  const handleModelShare = async (payload: RoomModelShareRequest) => {
    const page = documentId;
    const web = props.uiRuntime === 'webview' && props.webUrl;
    const destination = web
      ? { runtime: 'webview' as const, node: webView.node() }
      : { runtime: 'nsh' as const, node: surface.node() };
    const result: SpaceModelShareResult = props.onModelShare
      ? await props.onModelShare(payload)
      : {
          type: 'model_share_result',
          requestId: payload.requestId,
          ok: false,
          error: 'model_sharing_unavailable',
        };
    if (page !== documentId) return;
    if (destination.runtime === 'nsh') destination.node.postMessage(result);
    else destination.node.postMessage(encodeHostToWebViewMessage(result));
  };

  const handleMessage = (payload: unknown) => {
    if (isRoomModelShareRequest(payload)) {
      if (typeof payload.requestId === 'string') void handleModelShare(payload);
      return;
    }
    props.onMessage?.(payload);
  };

  const handleReady = () => {
    status.set('ready');
    errorMessage.set(null);
    props.onReady?.();
  };

  const handleError = (event: { message: string }) => {
    status.set('error');
    errorMessage.set(event.message);
    props.onError?.(event.message);
  };

  const capsuleDotColor = () => {
    const t = theme();
    const current = status();
    if (current === 'ready') return t.colors.accent;
    if (current === 'error') return t.surfaces.group.foregrounds.text;
    return t.surfaces.group.foregrounds.muted;
  };
  const badgeMuted = () =>
    resolveReadableToneForeground(theme().colors.muted, theme().colors.raised, {
      dark: darkBackground(theme().colors.raised),
      highContrast: theme().highContrast,
    });

  return (
    <View
      testID={props.testID ?? `room-plugin-surface-${props.spaceId}`}
      style={{
        flex: 1,
        flexDirection: 'column',
        backgroundColor: theme().colors.background,
        overflow: 'hidden',
        ...props.style,
      }}
    >
      {/* System-owned capsule bar sits outside the clipped plugin viewport so
          guest UI can never occlude, spoof, or hijack escape controls. */}
      <View
        testID={`room-plugin-capsule-${props.spaceId}`}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          paddingHorizontal: 12,
          paddingVertical: 6,
          gap: 8,
          backgroundColor: theme().surfaces.group.background,
          borderBottomWidth: theme().geometry.lineWidth,
          borderBottomColor: theme().colors.line,
        }}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 1 }}>
          <View
            style={{
              width: 7,
              height: 7,
              borderRadius: PILL,
              backgroundColor: capsuleDotColor(),
            }}
          />
          <Text
            style={{
              ...resolveSecondaryTextStyle(theme()),
              color: theme().surfaces.group.foregrounds.text,
              fontWeight: '600',
            }}
          >
            {props.title}
          </Text>
          {() =>
            props.communityBadge ? (
              <View
                testID={`room-plugin-community-badge-${props.spaceId}`}
                style={{
                  paddingHorizontal: 6,
                  paddingVertical: 1,
                  borderRadius: PILL,
                  backgroundColor: theme().colors.raised,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.line,
                }}
              >
                <Text style={{ ...resolveSecondaryTextStyle(theme()), color: badgeMuted() }}>
                  {props.communityBadge}
                </Text>
              </View>
            ) : null
          }
          {() =>
            props.trustBadge ? (
              <View
                style={{
                  paddingHorizontal: 6,
                  paddingVertical: 1,
                  borderRadius: PILL,
                  backgroundColor: theme().colors.raised,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.line,
                }}
              >
                <Text style={{ ...resolveSecondaryTextStyle(theme()), color: badgeMuted() }}>
                  {props.trustBadge}
                </Text>
              </View>
            ) : null
          }
        </View>

        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          {props.capsuleActions}
          {() =>
            props.onEscape ? (
              <Button
                emphasis="quiet"
                testID={`room-plugin-escape-${props.spaceId}`}
                onPress={() => props.onEscape?.()}
                style={resolveControlStyle(theme())}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    color: theme().surfaces.group.foregrounds.text,
                  }}
                >
                  {props.escapeLabel ?? 'Leave'}
                </Text>
              </Button>
            ) : null
          }
        </View>
      </View>

      <View
        testID={`room-plugin-stage-${props.spaceId}`}
        style={{ flex: 1, overflow: 'hidden', position: 'relative' }}
      >
        {() =>
          props.uiRuntime === 'webview' && props.webUrl ? (
            <WebView
              ref={webView.ref}
              testID={`room-plugin-webview-${props.spaceId}`}
              src={props.webUrl}
              incognito
              injectedJavaScriptBeforeContentLoaded={props.webBridgeScript}
              onLoadStart={() => {
                documentId++;
                status.set('loading');
                props.onLoadStart?.();
              }}
              onMessage={(ev) => {
                const parsed = parseWebViewToHostEnvelope(ev.data);
                if (!parsed) return;
                if (parsed.kind === 'ready') {
                  handleReady();
                } else if (parsed.kind === 'message') {
                  handleMessage(parsed.payload);
                } else if (parsed.kind === 'binary') {
                  props.onBinary?.(parsed.bytes);
                }
              }}
              onError={(ev) =>
                handleError({ message: ev.message || 'WebView plugin surface failed to load' })
              }
              style={{ flex: 1, width: '100%', height: '100%' }}
            />
          ) : (
            <PluginSurface
              ref={surface.ref}
              mediaScope={props.mediaScope}
              testID={`room-plugin-viewport-${props.spaceId}`}
              source={props.source}
              contentHash={props.contentHash}
              limits={props.limits}
              onReady={handleReady}
              onMessage={handleMessage}
              onBinary={props.onBinary}
              onError={handleError}
              style={{ flex: 1, width: '100%', height: '100%' }}
            />
          )
        }

        {() => {
          const err = errorMessage();
          if (err === null) return null;
          return (
            <View
              testID={`room-plugin-error-${props.spaceId}`}
              style={{
                position: 'absolute',
                top: 0,
                left: 0,
                right: 0,
                bottom: 0,
                alignItems: 'center',
                justifyContent: 'center',
                padding: 20,
                backgroundColor: theme().colors.background,
              }}
            >
              <View
                style={{
                  maxWidth: 420,
                  padding: 16,
                  gap: 8,
                  borderRadius: resolveThemeNominalRadius(theme(), 10),
                  backgroundColor: theme().surfaces.group.background,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.line,
                }}
              >
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    color: theme().surfaces.group.foregrounds.text,
                    fontWeight: '600',
                  }}
                >
                  {props.title}
                </Text>
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    color: resolveReadableToneForeground(
                      theme().surfaces.group.foregrounds.muted,
                      theme().surfaces.group.background,
                      theme(),
                    ),
                  }}
                >
                  {err}
                </Text>
                {props.onEscape ? (
                  <View style={{ flexDirection: 'row', justifyContent: 'flex-end', paddingTop: 4 }}>
                    <Button
                      emphasis="default"
                      label={props.escapeLabel ?? 'Leave'}
                      onPress={() => props.onEscape?.()}
                    />
                  </View>
                ) : null}
              </View>
            </View>
          );
        }}
      </View>
    </View>
  );
}

export interface SpaceSlotProps {
  /** Primary space stage (e.g. a poker table or canvas app). */
  primary: JSX.Element;
  /** Optional companion space slot (e.g. collapsible Room Chat drawer). */
  secondary?: JSX.Element;
  /** Controls whether `secondary` is mounted alongside `primary`. */
  secondaryVisible?: boolean | Accessor<boolean>;
  /** Side or bottom placement for the secondary slot (default `"right"`). */
  placement?: 'right' | 'bottom';
  /** Width (for `"right"`) or height (for `"bottom"`) of the secondary slot, in points. */
  secondaryExtent?: number;
  style?: ViewStyle;
  testID?: string;
}

/** Multi-space composition primitive for hosting a primary Room Space alongside
 * a companion drawer/pane (such as Room Chat). */
export function SpaceSlot(props: SpaceSlotProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const placement = () => props.placement ?? 'right';
  const extent = () => props.secondaryExtent ?? 340;
  const showSecondary = () => {
    if (!props.secondary) return false;
    const visible = props.secondaryVisible;
    if (typeof visible === 'function') return visible();
    return visible ?? true;
  };

  return (
    <View
      testID={props.testID ?? 'room-space-slot'}
      style={{
        flex: 1,
        flexDirection: placement() === 'right' ? 'row' : 'column',
        overflow: 'hidden',
        ...props.style,
      }}
    >
      <View testID="room-space-slot-primary" style={{ flex: 1, overflow: 'hidden' }}>
        {props.primary}
      </View>
      {() =>
        showSecondary() ? (
          <View
            testID="room-space-slot-secondary"
            style={
              placement() === 'right'
                ? {
                    width: extent(),
                    borderLeftWidth: theme().geometry.lineWidth,
                    borderLeftColor: theme().colors.line,
                    overflow: 'hidden',
                  }
                : {
                    height: extent(),
                    borderTopWidth: theme().geometry.lineWidth,
                    borderTopColor: theme().colors.line,
                    overflow: 'hidden',
                  }
            }
          >
            {props.secondary}
          </View>
        ) : null
      }
    </View>
  );
}
