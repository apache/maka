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
  batch,
  cleanup,
  computed,
  effect,
  lifecycle,
  PluginSurface,
  Scroll,
  signal,
  Text,
  token,
  untracked,
  View,
  WebView,
  type JSX,
  type PluginSurfaceLimits,
  type PluginSurfaceRef,
  type WebViewRef,
} from 'nsh';
import {
  SpaceAssetAssembler,
  buildSpaceWebUrl,
  buildWebViewSpaceBridgeScript,
  encodeHostToWebViewBinary,
  encodeHostToWebViewMessage,
  parseWebViewToHostEnvelope,
  type SpaceUiRuntime,
} from '../../../../../../packages/plugin-sdk/src/index.js';
import {
  CHAT_PACKAGE,
  decodeBase64Bytes,
  defaultChatLayout,
  encodeBase64Bytes,
  flattenInstalledRoomSpaces,
  isChatPrimary,
  isLocalSpaceMessage,
  isRoomModelShareRequest,
  mountSpaceInLayout,
  normalizeRoomLayout,
  primarySpaceBinding,
  switchPrimarySpace,
  unmountSpaceFromLayout,
  type InstalledRoomSpaceOption,
  type RoomLayout,
  type RoomSpaceBinding,
} from '../../../../workbench/app/roomSpacesCore';
import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import { registerSpaceWebAssets, unregisterSpaceWebAssets, watchHost } from '../../bridge';
import { currentLocale, tr } from '../../locale';
import { activeHostInfo, showToast } from '../../state/hostPool';
import { settingsRpc } from '../../state/settings/rpc';
import { spacing, type } from '../../theme/tokens';
import {
  ActionButton,
  BannerNotice,
  Button,
  GroupDivider,
  GroupRow,
  Icon,
  InsetGroup,
} from '../../ui';
import { ConversationSheet } from './ChatSheet';

type RoomSpaceConnectFrame = ServiceMethods['agent']['roomSpaceConnect']['output'];
type RoomManageResult = ServiceMethods['agent']['roomManage']['output'];

export type IosPluginSurfaceStatus = 'loading' | 'ready' | 'error';

export function IosRoomPluginSurface(props: {
  spaceId: string;
  title: string;
  trustBadge?: string;
  communityBadge?: string;
  uiRuntime?: SpaceUiRuntime;
  source: string;
  webUrl?: string;
  webBridgeScript?: string;
  contentHash?: string;
  limits?: PluginSurfaceLimits;
  surfaceRef?: (node: PluginSurfaceRef) => void;
  webViewRef?: (node: WebViewRef) => void;
  onLoadStart?: () => void;
  onReady?: () => void;
  onMessage?: (data: unknown) => void;
  onBinary?: (bytes: Uint8Array) => void;
  onError?: (message: string) => void;
  onEscape?: () => void;
  onOpenSpaces?: () => void;
  escapeLabel?: string;
}): JSX.Element {
  const status = signal<IosPluginSurfaceStatus>('loading');
  const errorMessage = signal<string | null>(null);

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

  const dotColor = () => {
    const current = status();
    if (current === 'ready') return token('primary');
    if (current === 'error') return token('destructive');
    return token('muted-foreground');
  };

  return (
    <View
      testID={`ios-room-plugin-surface-${props.spaceId}`}
      style={{
        flex: 1,
        flexDirection: 'column',
        backgroundColor: token('canvas'),
        overflow: 'hidden',
      }}
    >
      {/* Host-owned capsule sits as a sibling above the clipped plugin viewport
          so guest code can never cover or intercept escape controls. */}
      <View
        testID={`ios-room-plugin-capsule-${props.spaceId}`}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          paddingHorizontal: spacing.pageX,
          paddingVertical: 8,
          gap: 8,
          backgroundColor: token('surface'),
          borderBottomWidth: 0.5,
          borderBottomColor: token('separator'),
        }}
      >
        <View
          style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 1, minWidth: 0 }}
        >
          <View
            style={{
              width: 8,
              height: 8,
              borderRadius: 4,
              backgroundColor: dotColor(),
            }}
          />
          <Text
            style={{
              ...type.subheadline,
              color: token('foreground'),
              fontWeight: '600',
              flexShrink: 1,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {props.title}
          </Text>
          <If when={Boolean(props.communityBadge)}>
            <View
              testID={`ios-room-plugin-community-badge-${props.spaceId}`}
              style={{
                paddingHorizontal: 6,
                paddingVertical: 2,
                borderRadius: 999,
                backgroundColor: token('inline-card'),
              }}
            >
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {props.communityBadge}
              </Text>
            </View>
          </If>
          <If when={Boolean(props.trustBadge)}>
            <View
              style={{
                paddingHorizontal: 6,
                paddingVertical: 2,
                borderRadius: 999,
                backgroundColor: token('inline-card'),
              }}
            >
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {props.trustBadge}
              </Text>
            </View>
          </If>
        </View>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <If when={Boolean(props.onOpenSpaces)}>
            <ActionButton
              pill
              compact
              variant="quiet"
              minHeight={32}
              title={tr('Room spaces')}
              onPress={() => props.onOpenSpaces?.()}
            />
          </If>
          <If when={Boolean(props.onEscape)}>
            <ActionButton
              testID={`ios-room-plugin-escape-${props.spaceId}`}
              pill
              compact
              variant="secondary"
              minHeight={32}
              title={props.escapeLabel ?? tr('Back to chat')}
              onPress={() => props.onEscape?.()}
            />
          </If>
        </View>
      </View>

      <View style={{ flex: 1, overflow: 'hidden', position: 'relative' }}>
        <If
          when={props.uiRuntime === 'webview' && Boolean(props.webUrl)}
          else={
            <PluginSurface
              ref={props.surfaceRef}
              source={props.source}
              contentHash={props.contentHash}
              limits={props.limits}
              onReady={handleReady}
              onMessage={props.onMessage}
              onBinary={props.onBinary}
              onError={handleError}
              style={{ flex: 1 }}
            />
          }
        >
          <WebView
            ref={props.webViewRef}
            testID={`ios-room-plugin-webview-${props.spaceId}`}
            src={props.webUrl!}
            incognito
            injectedJavaScriptBeforeContentLoaded={props.webBridgeScript}
            onLoadStart={() => {
              status.set('loading');
              props.onLoadStart?.();
            }}
            onMessage={(ev) => {
              const parsed = parseWebViewToHostEnvelope(ev.data);
              if (!parsed) return;
              if (parsed.kind === 'ready') {
                handleReady();
              } else if (parsed.kind === 'message') {
                props.onMessage?.(parsed.payload);
              } else if (parsed.kind === 'binary') {
                props.onBinary?.(parsed.bytes);
              }
            }}
            onError={(ev) =>
              handleError({ message: ev.message || 'WebView plugin surface failed to load' })
            }
            style={{ flex: 1 }}
          />
        </If>

        <If when={status() === 'loading'}>
          <View
            style={{
              position: 'absolute',
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: token('canvas'),
              pointerEvents: 'none',
            }}
          >
            <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
              {tr('Loading room space…')}
            </Text>
          </View>
        </If>

        <If when={status() === 'error'}>
          <View
            style={{
              position: 'absolute',
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              alignItems: 'center',
              justifyContent: 'center',
              padding: spacing.pageX,
              gap: 12,
              backgroundColor: token('canvas'),
            }}
          >
            <BannerNotice
              tone="destructive"
              title={tr('Unavailable')}
              detail={errorMessage() ?? undefined}
            />
            <If when={Boolean(props.onEscape)}>
              <ActionButton
                pill
                compact
                variant="secondary"
                title={props.escapeLabel ?? tr('Back to chat')}
                onPress={() => props.onEscape?.()}
              />
            </If>
          </View>
        </If>
      </View>
    </View>
  );
}

export function IosRoomSpaceStage(props: {
  rootId: string;
  roomId: string;
  spaceId: string;
  title: string;
  active: () => boolean;
  onEscape: () => void;
  onOpenSpaces?: () => void;
}): JSX.Element {
  const rpc = settingsRpc(props.rootId);
  const generation = computed(() => activeHostInfo(props.rootId)?.generation);
  const uiSource = signal<string | null>(null);
  const uiRuntime = signal<SpaceUiRuntime>('nsh');
  const webUrl = signal<string | undefined>(undefined);
  const webBridgeScript = signal<string | undefined>(undefined);
  const contentHash = signal<string | undefined>(undefined);
  const spaceToken = signal<string | null>(null);
  const isGuest = signal(false);
  const isCommunity = signal(false);
  const connectError = signal<string | null>(null);
  const retrySeq = signal(0);
  const surfaceReady = signal(false);
  let surfaceRef: PluginSurfaceRef | null = null;
  let webViewRef: WebViewRef | null = null;
  let queuedMessages: unknown[] = [];
  let queuedBinaries: Uint8Array[] = [];

  const deliverMessage = (payload: unknown): boolean => {
    if (!surfaceReady()) return false;
    if (untracked(uiRuntime) === 'webview') {
      if (!webViewRef) return false;
      webViewRef.postMessage(encodeHostToWebViewMessage(payload));
      return true;
    }
    if (!surfaceRef) return false;
    surfaceRef.postMessage(payload);
    return true;
  };

  const deliverBinary = (bytes: Uint8Array): boolean => {
    if (!surfaceReady()) return false;
    if (untracked(uiRuntime) === 'webview') {
      if (!webViewRef) return false;
      webViewRef.postMessage(encodeHostToWebViewBinary(bytes));
      return true;
    }
    if (!surfaceRef) return false;
    surfaceRef.postBinary(bytes);
    return true;
  };

  const flushQueued = () => {
    if (!surfaceReady()) return;
    if (untracked(uiRuntime) === 'webview' ? !webViewRef : !surfaceRef) return;
    const msgs = queuedMessages;
    queuedMessages = [];
    for (const payload of msgs) {
      deliverMessage(payload);
    }
    const bins = queuedBinaries;
    queuedBinaries = [];
    for (const bytes of bins) {
      deliverBinary(bytes);
    }
  };

  // Push host locale initially and whenever the user switches iOS app language.
  effect(() => {
    const locale = currentLocale();
    if (!surfaceReady()) return;
    deliverMessage({ type: 'host_context', locale });
  });

  effect(() => {
    const connection = generation();
    const roomId = props.roomId;
    const spaceId = props.spaceId;
    void retrySeq();
    if (!props.active() || lifecycle() !== 'active' || connection === undefined || !spaceId) return;

    let disposed = false;
    let mountGen = 0;
    let registeredWebMountId: string | null = null;
    const assetAssembler = new SpaceAssetAssembler();
    const releaseRegisteredMount = () => {
      if (!registeredWebMountId) return;
      const toRelease = registeredWebMountId;
      registeredWebMountId = null;
      void unregisterSpaceWebAssets(toRelease).catch(() => {});
    };
    batch(() => {
      uiSource.set(null);
      uiRuntime.set('nsh');
      webUrl.set(undefined);
      webBridgeScript.set(undefined);
      contentHash.set(undefined);
      spaceToken.set(null);
      isCommunity.set(false);
      connectError.set(null);
      surfaceReady.set(false);
    });
    queuedMessages = [];
    queuedBinaries = [];

    const onFrame = (frame: RoomSpaceConnectFrame) => {
      if (disposed) return;
      if (frame.kind === 'asset') {
        try {
          assetAssembler.push({
            path: frame.path,
            data: frame.data,
            chunkIndex: frame.chunkIndex,
            chunkCount: frame.chunkCount,
          });
        } catch (cause) {
          mountGen += 1;
          connectError.set(cause instanceof Error ? cause.message : String(cause));
        }
      } else if (frame.kind === 'connected') {
        const runtime: SpaceUiRuntime = frame.uiRuntime === 'webview' ? 'webview' : 'nsh';
        const community = Boolean(frame.isCommunity);
        if (runtime === 'webview') {
          const entry = frame.uiEntry || 'index.html';
          let stagedAssets: Record<string, string>;
          try {
            stagedAssets = assetAssembler.finalize();
          } catch (cause) {
            assetAssembler.clear();
            mountGen += 1;
            connectError.set(cause instanceof Error ? cause.message : String(cause));
            return;
          }
          assetAssembler.clear();
          if (!Object.hasOwn(stagedAssets, entry) && frame.uiSource) {
            stagedAssets[entry] = encodeBase64Bytes(new TextEncoder().encode(frame.uiSource));
          }
          const myGen = ++mountGen;
          const script = buildWebViewSpaceBridgeScript({
            locale: untracked(currentLocale),
            spaceId,
            roomId,
            runtime: 'webview',
            isCommunity: community,
          });
          void registerSpaceWebAssets(spaceId, entry, stagedAssets)
            .then(({ mountId }) => {
              if (disposed || myGen !== mountGen) {
                void unregisterSpaceWebAssets(mountId).catch(() => {});
                return;
              }
              releaseRegisteredMount();
              registeredWebMountId = mountId;
              const url = buildSpaceWebUrl(mountId, entry);
              batch(() => {
                spaceToken.set(frame.token);
                uiRuntime.set('webview');
                webUrl.set(url);
                webBridgeScript.set(script);
                uiSource.set(frame.uiSource);
                contentHash.set(frame.contentHash);
                isGuest.set(Boolean(frame.isGuest));
                isCommunity.set(community);
                connectError.set(null);
              });
            })
            .catch((cause) => {
              if (!disposed && myGen === mountGen) {
                connectError.set(cause instanceof Error ? cause.message : String(cause));
              }
            });
          return;
        }
        mountGen += 1;
        releaseRegisteredMount();
        batch(() => {
          spaceToken.set(frame.token);
          uiRuntime.set('nsh');
          webUrl.set(undefined);
          webBridgeScript.set(undefined);
          uiSource.set(frame.uiSource);
          contentHash.set(frame.contentHash);
          isGuest.set(Boolean(frame.isGuest));
          isCommunity.set(community);
          connectError.set(null);
        });
      } else if (frame.kind === 'message') {
        if (isLocalSpaceMessage(frame.payload)) return;
        if (!deliverMessage(frame.payload)) {
          queuedMessages.push(frame.payload);
        }
      } else if (frame.kind === 'binary') {
        const bytes = decodeBase64Bytes(frame.data);
        if (!deliverBinary(bytes)) {
          queuedBinaries.push(bytes);
        }
      } else if (frame.kind === 'error') {
        mountGen += 1;
        connectError.set(frame.message);
      } else if (frame.kind === 'closed') {
        mountGen += 1;
        batch(() => {
          spaceToken.set(null);
          connectError.set(frame.reason ?? tr('Connection to room space closed.'));
        });
      }
    };

    const onError = (cause: unknown) => {
      if (disposed) return;
      mountGen += 1;
      batch(() => {
        spaceToken.set(null);
        connectError.set(cause instanceof Error ? cause.message : String(cause));
      });
    };

    const onEnd = () => {
      if (disposed) return;
      mountGen += 1;
      batch(() => {
        spaceToken.set(null);
        if (!connectError()) {
          connectError.set(tr('Connection to room space closed.'));
        }
      });
    };

    const stop = watchHost<RoomSpaceConnectFrame>(
      props.rootId,
      connection,
      crypto.randomUUID(),
      'roomSpaceConnect',
      { roomId, spaceId },
      onFrame,
      onError,
      undefined,
      'agent',
      onEnd,
    );
    cleanup(() => {
      disposed = true;
      mountGen += 1;
      stop();
      releaseRegisteredMount();
    });
  });

  const notifyActionFailure = (payload: unknown, message: string) => {
    if (
      payload &&
      typeof payload === 'object' &&
      !Array.isArray(payload) &&
      (payload as { type?: unknown }).type === 'action'
    ) {
      const requestId = (payload as { requestId?: unknown }).requestId;
      deliverMessage({
        type: 'action_result',
        ...(typeof requestId === 'string' ? { requestId } : {}),
        ok: false,
        error: message,
      });
    }
  };

  const handlePluginMessage = (data: unknown) => {
    if (isRoomModelShareRequest(data)) {
      const result = {
        type: 'model_share_result',
        requestId: data.requestId,
        ok: false,
        error: 'model_sharing_unavailable',
      };
      if (!deliverMessage(result)) queuedMessages.push(result);
      return;
    }
    const currentToken = untracked(spaceToken);
    if (!currentToken) {
      const msg = tr('Room space is disconnected.');
      notifyActionFailure(data, msg);
      connectError.set(msg);
      return;
    }
    void rpc
      .query('agent', 'roomSpaceSend', {
        token: currentToken,
        kind: 'message',
        payload: data,
      })
      .catch((cause) => {
        const msg = cause instanceof Error ? cause.message : String(cause);
        notifyActionFailure(data, msg);
        connectError.set(msg);
      });
  };

  const handlePluginBinary = (bytes: Uint8Array) => {
    const currentToken = untracked(spaceToken);
    if (!currentToken) return;
    void rpc
      .query('agent', 'roomSpaceSend', {
        token: currentToken,
        kind: 'binary',
        data: encodeBase64Bytes(bytes),
      })
      .catch(() => {
        // Best-effort datagrams never tear down the active Space surface.
      });
  };

  return (
    <View testID={`ios-room-space-stage-${props.spaceId}`} style={{ flex: 1 }}>
      <If
        when={uiSource() !== null && connectError() === null}
        else={
          <View
            style={{
              flex: 1,
              alignItems: 'center',
              justifyContent: 'center',
              padding: spacing.pageX,
              gap: 12,
              backgroundColor: token('canvas'),
            }}
          >
            <If
              when={connectError() !== null}
              else={
                <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                  {tr('Loading room space…')}
                </Text>
              }
            >
              <BannerNotice
                tone="warning"
                title={connectError() ?? tr('Room space is disconnected.')}
                actionLabel={tr('Retry')}
                onAction={() => retrySeq.update((n) => n + 1)}
              />
            </If>
            <ActionButton
              pill
              compact
              variant="secondary"
              title={tr('Back to chat')}
              onPress={props.onEscape}
            />
          </View>
        }
      >
        <IosRoomPluginSurface
          spaceId={props.spaceId}
          title={props.title}
          trustBadge={isGuest() ? tr('Guest CAS') : undefined}
          communityBadge={isCommunity() ? tr('Community plugin') : undefined}
          uiRuntime={uiRuntime()}
          source={uiSource()!}
          webUrl={webUrl()}
          webBridgeScript={webBridgeScript()}
          contentHash={contentHash()}
          surfaceRef={(node) => {
            surfaceRef = node;
            flushQueued();
          }}
          webViewRef={(node) => {
            webViewRef = node;
            flushQueued();
          }}
          onLoadStart={() => surfaceReady.set(false)}
          onReady={() => {
            surfaceReady.set(true);
            flushQueued();
            handlePluginMessage({ type: 'ready' });
          }}
          onMessage={handlePluginMessage}
          onBinary={handlePluginBinary}
          onError={(msg) => connectError.set(msg)}
          onEscape={props.onEscape}
          onOpenSpaces={props.onOpenSpaces}
          escapeLabel={tr('Back to chat')}
        />
      </If>
    </View>
  );
}

export function RoomSpaceReturnBanner(props: {
  spaceTitle: string;
  onReturn: () => void;
  onOpenSpaces?: () => void;
}): JSX.Element {
  return (
    <View
      testID="ios-room-space-return-banner"
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'space-between',
        paddingHorizontal: spacing.pageX,
        paddingVertical: 8,
        gap: 8,
        backgroundColor: token('surface'),
        borderBottomWidth: 0.5,
        borderBottomColor: token('separator'),
      }}
    >
      <View
        style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 1, minWidth: 0 }}
      >
        <View
          style={{
            width: 8,
            height: 8,
            borderRadius: 4,
            backgroundColor: token('primary'),
          }}
        />
        <Text
          style={{
            ...type.footnote,
            color: token('foreground'),
            flexShrink: 1,
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {tr('Return to {space}', { space: props.spaceTitle })}
        </Text>
      </View>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
        <If when={Boolean(props.onOpenSpaces)}>
          <ActionButton
            pill
            compact
            variant="quiet"
            minHeight={32}
            title={tr('Room spaces')}
            onPress={() => props.onOpenSpaces?.()}
          />
        </If>
        <ActionButton
          testID="ios-room-space-return-button"
          pill
          compact
          minHeight={32}
          title={tr('Return')}
          onPress={props.onReturn}
        />
      </View>
    </View>
  );
}

export function useRoomSpaceLayout(options: {
  rootId: string;
  sessionId: string;
  generation: () => number | undefined;
  active: () => boolean;
  enabled?: () => boolean;
  guest: boolean;
}) {
  const rpc = settingsRpc(options.rootId, options.generation);
  const layout = signal<RoomLayout>(defaultChatLayout());
  const installedSpaces = signal<InstalledRoomSpaceOption[]>([]);
  const localEscapedToChat = signal(false);
  const localSpaceId = signal<string | null>(null);
  const spacesOpen = signal(false);
  const busy = signal(false);

  const isEnabled = () => (options.enabled ? options.enabled() : true);

  const loadLayout = async () => {
    if (!isEnabled() || options.generation() === undefined) return;
    try {
      const res: RoomManageResult = await rpc.mutate('agent', 'roomManage', {
        sessionId: options.sessionId,
        action: { kind: 'read_core' },
      });
      if (res.kind !== 'core') return;
      const next = normalizeRoomLayout(res.core.layout);
      const prevPrimary = untracked(layout).primary;
      layout.set(next);
      const chosen = untracked(localSpaceId);
      if (chosen && !next.spaces.some((s) => s.id === chosen)) {
        localSpaceId.set(null);
      }
      if (next.primary !== prevPrimary) {
        localSpaceId.set(null);
        localEscapedToChat.set(false);
      }
    } catch {
      // Rooms without core layout fall back to built-in chat.
    }
  };

  const refreshInstalled = async () => {
    if (options.guest || !isEnabled() || options.generation() === undefined) return;
    try {
      const res = await rpc.query('deploymentManager', 'roomSpaces', {});
      installedSpaces.set(flattenInstalledRoomSpaces(res));
    } catch {
      // Keep previous list if host query fails.
    }
  };

  const updateLayout = async (next: RoomLayout): Promise<boolean> => {
    if (options.guest || busy()) return false;
    busy.set(true);
    try {
      const res: RoomManageResult = await rpc.mutate('agent', 'roomManage', {
        sessionId: options.sessionId,
        action: { kind: 'set_layout', layout: next },
      });
      if (res.kind === 'layout_updated') {
        layout.set(normalizeRoomLayout(res.layout));
        localSpaceId.set(null);
        localEscapedToChat.set(false);
        return true;
      }
      return false;
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
      return false;
    } finally {
      busy.set(false);
    }
  };

  effect(() => {
    const gen = options.generation();
    if (!isEnabled() || !options.active() || lifecycle() !== 'active' || gen === undefined) return;
    void loadLayout();
    if (!options.guest) void refreshInstalled();
  });

  const activeBinding = computed(() => {
    const current = layout();
    const chosen = options.guest ? localSpaceId() : null;
    if (chosen) {
      const found = current.spaces.find((s) => s.id === chosen);
      if (found) return found;
    }
    return primarySpaceBinding(current);
  });
  const activeIsPlugin = computed(() => {
    const binding = activeBinding();
    return Boolean(binding && binding.package !== CHAT_PACKAGE);
  });
  const pluginSpaceActive = computed(() => !localEscapedToChat() && activeIsPlugin());
  const escapedFromPlugin = computed(() => localEscapedToChat() && activeIsPlugin());
  const primaryTitle = computed(() => {
    const binding = activeBinding();
    if (!binding || binding.package === CHAT_PACKAGE) return tr('Chat');
    const matched = installedSpaces().find(
      (item) => item.packageId === binding.package && item.spaceId === binding.entry,
    );
    return matched?.displayName ?? binding.id;
  });

  const selectLocalSpace = (spaceId: string) => {
    localSpaceId.set(spaceId);
    localEscapedToChat.set(false);
  };

  const escapeToChat = () => {
    const current = layout();
    const chat = current.spaces.find((s) => s.package === CHAT_PACKAGE);
    if (!options.guest && chat) {
      void updateLayout(switchPrimarySpace(current, chat.id));
    } else {
      localEscapedToChat.set(true);
    }
  };

  const returnToSpace = () => {
    localEscapedToChat.set(false);
  };

  const openSpaces = () => {
    void loadLayout();
    if (!options.guest) void refreshInstalled();
    spacesOpen.set(true);
  };

  return {
    layout,
    installedSpaces,
    activeBinding,
    pluginSpaceActive,
    escapedFromPlugin,
    primaryTitle,
    spacesOpen,
    busy,
    loadLayout,
    refreshInstalled,
    updateLayout,
    selectLocalSpace,
    escapeToChat,
    returnToSpace,
    openSpaces,
  };
}

export function RoomSpacesSheet(props: {
  guest: boolean;
  layout: () => RoomLayout;
  activeSpaceId: () => string;
  installedSpaces: () => InstalledRoomSpaceOption[];
  escapedToChat: () => boolean;
  busy: () => boolean;
  onSelectLocalSpace: (spaceId: string) => void;
  onEscapeToChat: () => void;
  onUpdateLayout: (next: RoomLayout) => Promise<boolean>;
  onClose: () => void;
}): JSX.Element {
  const spaceLabel = (binding: RoomSpaceBinding) => {
    if (binding.package === CHAT_PACKAGE) return tr('Chat');
    const matched = props
      .installedSpaces()
      .find((item) => item.packageId === binding.package && item.spaceId === binding.entry);
    return matched?.displayName ?? binding.id;
  };

  const unmountedInstalled = computed(() => {
    const mounted = props.layout().spaces;
    return props
      .installedSpaces()
      .filter(
        (opt) => !mounted.some((s) => s.package === opt.packageId && s.entry === opt.spaceId),
      );
  });

  return (
    <ConversationSheet title={tr('Room spaces')} onClose={props.onClose}>
      <Scroll
        style={{ flex: 1 }}
        contentStyle={{
          paddingHorizontal: spacing.pageX,
          paddingTop: 12,
          paddingBottom: 'env(safe-area-inset-bottom)',
          gap: 16,
        }}
      >
        <InsetGroup header={tr('Mounted spaces')}>
          <Each of={props.layout().spaces} key={(s) => s.id}>
            {(space, index) => {
              const isPrimary = () =>
                space().id === props.activeSpaceId() && !props.escapedToChat();
              const isChat = () => space().package === CHAT_PACKAGE;
              return (
                <View>
                  <If when={index() > 0}>
                    <GroupDivider />
                  </If>
                  <GroupRow
                    title={spaceLabel(space())}
                    selected={isPrimary()}
                    trailing={
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <If when={!isPrimary()}>
                          <ActionButton
                            pill
                            compact
                            variant="secondary"
                            minHeight={30}
                            disabled={props.busy()}
                            title={tr('Switch')}
                            onPress={() => {
                              if (props.guest) {
                                if (isChat()) props.onEscapeToChat();
                                else props.onSelectLocalSpace(space().id);
                                props.onClose();
                              } else {
                                void props
                                  .onUpdateLayout(switchPrimarySpace(props.layout(), space().id))
                                  .then((ok) => {
                                    if (ok) props.onClose();
                                  });
                              }
                            }}
                          />
                        </If>
                        <If when={!props.guest && !isChat()}>
                          <Button
                            accessibilityLabel={tr('Remove')}
                            disabled={props.busy()}
                            style={{
                              minWidth: 32,
                              minHeight: 32,
                              alignItems: 'center',
                              justifyContent: 'center',
                            }}
                            onPress={() =>
                              void props.onUpdateLayout(
                                unmountSpaceFromLayout(props.layout(), space().id),
                              )
                            }
                          >
                            <Icon name="trash" color={token('destructive')} size={16} />
                          </Button>
                        </If>
                      </View>
                    }
                  />
                </View>
              );
            }}
          </Each>
        </InsetGroup>

        <If when={!props.guest}>
          <InsetGroup header={tr('Installed room plugins')}>
            <If
              when={unmountedInstalled().length > 0}
              else={
                <GroupRow
                  title={
                    props.installedSpaces().length === 0
                      ? tr('No room plugins installed yet.')
                      : tr('All installed room plugins are mounted in this room.')
                  }
                />
              }
            >
              <Each of={unmountedInstalled()} key={(opt) => `${opt.packageId}:${opt.spaceId}`}>
                {(opt, index) => (
                  <View>
                    <If when={index() > 0}>
                      <GroupDivider />
                    </If>
                    <GroupRow
                      title={opt().displayName}
                      subtitle={opt().description || undefined}
                      trailing={
                        <ActionButton
                          pill
                          compact
                          minHeight={30}
                          disabled={props.busy()}
                          title={tr('Add to room')}
                          onPress={() => {
                            const next = mountSpaceInLayout(props.layout(), opt(), true);
                            void props.onUpdateLayout(next).then((ok) => {
                              if (ok) props.onClose();
                            });
                          }}
                        />
                      }
                    />
                  </View>
                )}
              </Each>
            </If>
          </InsetGroup>
        </If>
      </Scroll>
    </ConversationSheet>
  );
}
