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
  keyboardFrame,
  safeAreaInsets,
  lifecycle,
  platform,
  PluginSurface,
  Scroll,
  signal,
  Text,
  token,
  untracked,
  View,
  WebView,
  windowSize,
  type JSX,
  type PluginSurfaceLimits,
  type PluginSurfaceRef,
  type WebViewRef,
} from 'nsh';
import { MenuButton } from 'nsh/base';
import { glassSurfaceStyle } from '../../ui/Glass';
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
  createRoomSpaceViewEvents,
  decodeBase64Bytes,
  defaultChatLayout,
  encodeBase64Bytes,
  flattenInstalledRoomSpaces,
  isChatPrimary,
  isLocalSpaceMessage,
  mountSpaceInLayout,
  primarySpaceBinding,
  switchPrimarySpace,
  unmountSpaceFromLayout,
  type InstalledRoomSpaceOption,
  type RoomLayout,
  type RoomSpaceBinding,
} from '../../../../workbench/app/roomSpacesCore';
import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import {
  hostQuery,
  registerSpaceWebAssets,
  unregisterSpaceWebAssets,
  watchHost,
} from '../../bridge';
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
import { createRoomSpaceLayoutController, roomSpaceBottomPadding } from './roomSpaceLayout';

type RoomSpaceConnectFrame = ServiceMethods['agent']['roomSpaceConnect']['output'];
type RoomManageResult = ServiceMethods['agent']['roomManage']['output'];

export type IosPluginSurfaceStatus = 'loading' | 'ready' | 'error';

export function IosRoomPluginSurface(props: {
  spaceId: string;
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
        </View>
      </If>
    </View>
  );
}

export function IosRoomSpaceStage(props: {
  rootId: string;
  roomId: string;
  roomTitle: string;
  space: ReturnType<typeof useRoomSpaceLayout>;
  active: () => boolean;
  onBack: () => void;
  onInfo: () => void;
}): JSX.Element {
  const space = props.space;
  const insets = safeAreaInsets();
  const generation = computed(() => activeHostInfo(props.rootId)?.generation);
  const activeSpaceId = computed(() => space.activeBinding()?.id ?? '');
  const uiSource = signal<string | null>(null);
  const uiRuntime = signal<SpaceUiRuntime>('nsh');
  const webUrl = signal<string | undefined>(undefined);
  const webBridgeScript = signal<string | undefined>(undefined);
  const contentHash = signal<string | undefined>(undefined);
  const spaceToken = signal<{ token: string; generation: number } | null>(null);
  const isGuest = signal(false);
  const isCommunity = signal(false);
  const connectError = signal<string | null>(null);
  const retrySeq = signal(0);
  const surfaceReady = signal(false);
  let surfaceRef: PluginSurfaceRef | null = null;
  let webViewRef: WebViewRef | null = null;
  let queuedMessages: unknown[] = [];
  let queuedBinaries: Uint8Array[] = [];
  let closeStream: (() => void) | null = null;

  const disconnect = (message?: string) => {
    batch(() => {
      spaceToken.set(null);
      surfaceReady.set(false);
      surfaceRef = null;
      webViewRef = null;
      queuedMessages = [];
      queuedBinaries = [];
      closeStream?.();
      closeStream = null;
      if (message !== undefined) connectError.set(message);
    });
  };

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
    const spaceId = activeSpaceId();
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
      isGuest.set(false);
      isCommunity.set(false);
      connectError.set(null);
    });

    const onError = (cause: unknown) => {
      if (!disposed) disconnect(cause instanceof Error ? cause.message : String(cause));
    };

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
          onError(cause);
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
            onError(cause);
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
                spaceToken.set({ token: frame.token, generation: connection });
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
              if (myGen === mountGen) onError(cause);
            });
          return;
        }
        mountGen += 1;
        releaseRegisteredMount();
        batch(() => {
          spaceToken.set({ token: frame.token, generation: connection });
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
        disconnect(frame.message);
      } else if (frame.kind === 'closed') {
        disconnect(frame.reason ?? tr('Connection to room space closed.'));
      }
    };

    const onEnd = () => {
      if (!disposed) disconnect(tr('Connection to room space closed.'));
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
    closeStream = () => {
      disposed = true;
      mountGen += 1;
      stop();
      releaseRegisteredMount();
    };
    cleanup(disconnect);
  });

  const renderSurface = (active: { token: string; generation: number }) => {
    const events = createRoomSpaceViewEvents(active.token, {
      currentToken: () =>
        props.active() && generation() === active.generation
          ? (untracked(spaceToken)?.token ?? null)
          : null,
      send: (input) => hostQuery('agent', 'roomSpaceSend', input, props.rootId, active.generation),
      deliverMessage(payload) {
        if (!deliverMessage(payload)) queuedMessages.push(payload);
      },
      setReady(ready) {
        surfaceReady.set(ready);
        if (!ready) return;
        flushQueued();
      },
      onError: disconnect,
    });
    return (
      <IosRoomPluginSurface
        spaceId={activeSpaceId()}
        uiRuntime={uiRuntime()}
        source={uiSource()!}
        webUrl={webUrl()}
        webBridgeScript={webBridgeScript()}
        contentHash={contentHash()}
        surfaceRef={(node) => {
          if (!events.isCurrent()) return;
          surfaceRef = node;
          flushQueued();
        }}
        webViewRef={(node) => {
          if (!events.isCurrent()) return;
          webViewRef = node;
          flushQueued();
        }}
        onLoadStart={events.onLoadStart}
        onReady={events.onReady}
        onMessage={events.onMessage}
        onBinary={events.onBinary}
        onError={events.onError}
      />
    );
  };

  const source = () =>
    [isCommunity() && tr('Community plugin'), isGuest() && tr('Guest CAS')]
      .filter(Boolean)
      .join(' · ');
  const status = () =>
    generation() === undefined
      ? tr('Offline')
      : connectError() !== null
        ? tr('Unavailable')
        : surfaceReady()
          ? tr('Connected')
          : tr('Loading…');
  const controls = {
    minWidth: spacing.rowMinHeight,
    minHeight: spacing.rowMinHeight,
    alignItems: 'center',
    justifyContent: 'center',
  } as const;
  const fullscreen = space.fullscreen;
  return (
    <View
      testID={`ios-room-space-stage-${activeSpaceId()}`}
      style={{ flex: 1, backgroundColor: token('canvas') }}
    >
      <If when={!fullscreen()}>
        <View
          style={{
            paddingTop: insets().top,
            paddingLeft: insets().left,
            paddingRight: insets().right + 100,
            flexDirection: 'row',
            alignItems: 'center',
            minHeight: insets().top + 52,
          }}
        >
          <Button accessibilityLabel={tr('Back')} onPress={props.onBack} style={controls}>
            <Icon name="chevronLeft" size={20} color={token('foreground')} />
          </Button>
          <Button
            accessibilityLabel={[tr('Room spaces'), props.roomTitle, space.primaryTitle(), source()]
              .filter(Boolean)
              .join(', ')}
            onPress={space.openSpaces}
            style={{
              flex: 1,
              minWidth: 0,
              minHeight: spacing.rowMinHeight,
              paddingVertical: 4,
              justifyContent: 'center',
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
              <Text
                style={{
                  ...type.subheadlineMedium,
                  color: token('foreground'),
                  flexShrink: 1,
                  numberOfLines: 1,
                  textOverflow: 'ellipsis',
                }}
              >
                {space.primaryTitle()}
              </Text>
              <Icon name="chevronDown" size={12} color={token('muted-foreground')} />
            </View>
            <Text
              testID={
                isCommunity() ? `ios-room-plugin-community-badge-${activeSpaceId()}` : undefined
              }
              style={{
                ...type.caption,
                color: token('muted-foreground'),
                flexShrink: 1,
                numberOfLines: 1,
                textOverflow: 'ellipsis',
              }}
            >
              {[isCommunity() && tr('Community plugin'), props.roomTitle]
                .filter(Boolean)
                .join(' · ')}
            </Text>
          </Button>
        </View>
      </If>
      <View
        style={{
          flex: 1,
          overflow: 'hidden',
          paddingLeft: fullscreen() ? 0 : insets().left,
          paddingRight: fullscreen() ? 0 : insets().right,
          paddingBottom: roomSpaceBottomPadding({
            fullscreen: fullscreen(),
            keyboardHeight: keyboardFrame().height,
            bottomInset: insets().bottom,
          }),
        }}
      >
        <If
          when={generation() !== undefined && connectError() === null ? spaceToken() : null}
          else={
            <View
              style={{
                flex: 1,
                alignItems: 'center',
                justifyContent: 'center',
                paddingTop: (fullscreen() ? insets().top : 0) + spacing.pageX,
                paddingRight: (fullscreen() ? insets().right : 0) + spacing.pageX,
                paddingBottom:
                  (fullscreen() && keyboardFrame().height === 0 ? insets().bottom : 0) +
                  spacing.pageX,
                paddingLeft: (fullscreen() ? insets().left : 0) + spacing.pageX,
                gap: 12,
                backgroundColor: token('canvas'),
              }}
            >
              <If
                when={generation() === undefined}
                else={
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
                }
              >
                <BannerNotice tone="warning" title={tr('Computer is offline')} />
              </If>
            </View>
          }
        >
          {(current) => renderSurface(current())}
        </If>
      </View>
      {/* A sibling above the clipped guest surface keeps escape under host control. */}
      <View
        testID={`ios-room-plugin-capsule-${activeSpaceId()}`}
        style={{
          position: 'absolute',
          right: insets().right + 8,
          top: insets().top + 4,
          flexDirection: 'row',
          alignItems: 'center',
          ...glassSurfaceStyle(spacing.pillRadius),
        }}
      >
        <MenuButton
          accessibilityLabel={tr('More')}
          items={[
            ...(space.toggleFullscreen
              ? [
                  {
                    id: 'fullscreen',
                    label: fullscreen() ? tr('Exit fullscreen') : tr('Enter fullscreen'),
                    icon: fullscreen()
                      ? 'arrow.down.right.and.arrow.up.left'
                      : 'arrow.up.left.and.arrow.down.right',
                  },
                ]
              : []),
            {
              id: 'spaces',
              label: tr('Room spaces'),
              subtitle: [space.primaryTitle(), source(), status()].filter(Boolean).join(' · '),
              icon: 'square.grid.2x2',
            },
            { id: 'info', label: tr('Room info'), subtitle: props.roomTitle, icon: 'info.circle' },
          ]}
          onSelect={({ id }) => {
            if (id === 'fullscreen') space.toggleFullscreen?.();
            else if (id === 'spaces') space.openSpaces();
            else if (id === 'info') props.onInfo();
          }}
        >
          <View style={controls}>
            <Icon name="more" size={20} color={token('glass-foreground')} />
          </View>
        </MenuButton>
        <View
          style={{ height: 18, width: spacing.hairline, backgroundColor: token('separator') }}
        />
        <Button
          testID={`ios-room-plugin-escape-${activeSpaceId()}`}
          accessibilityLabel={tr('Back to chat')}
          onPress={space.escapeToChat}
          style={controls}
        >
          <Icon name="close" size={18} color={token('glass-foreground')} />
        </Button>
      </View>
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

function useRoomSpaceFullscreen(pluginSpaceActive: () => boolean) {
  // Only iOS forwards local safe-area insets to the embedded plugin.
  if (platform.os !== 'ios') return { fullscreen: () => false, toggleFullscreen: undefined };

  const landscape = computed(() => pluginSpaceActive() && windowSize().width > windowSize().height);
  const override = signal<boolean>();
  effect(() => {
    void landscape();
    void pluginSpaceActive();
    override.set(undefined);
  });
  const fullscreen = computed(() => pluginSpaceActive() && (override() ?? landscape()));
  return { fullscreen, toggleFullscreen: () => override.set(!fullscreen()) };
}

export function useRoomSpaceLayout(options: {
  rootId: string;
  sessionId: string;
  generation: () => number | undefined;
  active: () => boolean;
  enabled?: () => boolean;
  roomState?: () => { layout?: RoomLayout | null } | null | undefined;
  guest: boolean;
}) {
  const rpc = settingsRpc(options.rootId, options.generation, options.generation);
  const layout = signal<RoomLayout>(defaultChatLayout());
  const installedSpaces = signal<InstalledRoomSpaceOption[]>([]);
  const catalogError = signal<string | null>(null);
  const layoutError = signal<string | null>(null);
  const localEscapedToChat = signal(false);
  const localSpaceId = signal<string | null>(null);
  const spacesOpen = signal(false);
  const busy = signal(false);

  const isEnabled = () => (options.enabled ? options.enabled() : true);

  const controller = createRoomSpaceLayoutController({
    guest: options.guest,
    generation: options.generation,
    isEnabled,
    readState: options.roomState ? () => untracked(options.roomState!) : undefined,
    readCore: async () => {
      const core = await rpc.query('agent', 'roomCore', {
        sessionId: options.sessionId,
      });
      return core.layout;
    },
    readInstalled: async () => {
      const res = await rpc.query('deploymentManager', 'roomSpaces', {});
      return flattenInstalledRoomSpaces(res);
    },
    writeLayout: async (next) => {
      const res: RoomManageResult = await rpc.mutate('agent', 'roomManage', {
        sessionId: options.sessionId,
        action: { kind: 'set_layout', layout: next },
      });
      return res.kind === 'layout_updated'
        ? { updated: true, layout: res.layout }
        : { updated: false };
    },
    getLayout: () => untracked(layout),
    setLayout: (next) => layout.set(next),
    getLocalSpaceId: () => untracked(localSpaceId),
    setLocalSpaceId: (spaceId) => localSpaceId.set(spaceId),
    setLocalEscapedToChat: (escaped) => localEscapedToChat.set(escaped),
    setInstalledSpaces: (spaces) => installedSpaces.set(spaces),
    setLayoutError: (error) => layoutError.set(error),
    setCatalogError: (error) => catalogError.set(error),
    getBusy: () => busy(),
    setBusy: (nextBusy) => busy.set(nextBusy),
    onUpdateError: (message) => showToast(message),
  });
  cleanup(controller.dispose);
  const { loadLayout, refreshInstalled, syncInitialLayout, updateLayout } = controller;

  effect(() => {
    const gen = options.generation();
    if (!isEnabled() || !options.active() || lifecycle() !== 'active' || gen === undefined) return;
    syncInitialLayout();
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
      const gen = options.generation();
      void updateLayout(switchPrimarySpace(current, chat.id)).then((updated) => {
        if (
          controller.isAlive() &&
          options.generation() === gen &&
          !updated &&
          layout().primary === current.primary
        ) {
          localEscapedToChat.set(true);
        }
      });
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
    catalogError,
    layoutError,
    activeBinding,
    pluginSpaceActive,
    ...useRoomSpaceFullscreen(pluginSpaceActive),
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
  layoutError: () => string | null;
  catalogError: () => string | null;
  onRetry: () => void;
  escapedToChat: () => boolean;
  busy: () => boolean;
  onSelectLocalSpace: (spaceId: string) => void;
  onEscapeToChat: () => void;
  onUpdateLayout: (next: RoomLayout) => Promise<boolean>;
  onClose: () => void;
}): JSX.Element {
  const spaceName = (binding: RoomSpaceBinding) => {
    if (binding.package === CHAT_PACKAGE) return tr('Chat');
    const matched = props
      .installedSpaces()
      .find((item) => item.packageId === binding.package && item.spaceId === binding.entry);
    return matched?.displayName ?? binding.id;
  };

  const spaceLabels = computed(() => {
    const labels = new Map<string, string>();
    const seen = new Set<string>();
    const duplicates = new Set<string>();
    for (const space of props.layout().spaces) {
      const name = spaceName(space);
      if (seen.has(name)) duplicates.add(name);
      seen.add(name);
      labels.set(space.id, name);
    }
    for (const [id, name] of labels) {
      if (duplicates.has(name)) labels.set(id, name + ' · ' + id);
    }
    return labels;
  });

  const removable = computed(() => {
    const { spaces } = props.layout();
    return props.guest || spaces.length <= 1
      ? []
      : spaces.filter((space) => space.package !== CHAT_PACKAGE);
  });
  const selected = (space: RoomSpaceBinding) =>
    props.escapedToChat() ? space.package === CHAT_PACKAGE : space.id === props.activeSpaceId();
  const removalId = (space: RoomSpaceBinding) =>
    JSON.stringify([space.id, space.package, space.entry]);
  const switchTo = (space: RoomSpaceBinding) => {
    if (props.guest) {
      if (space.package === CHAT_PACKAGE) props.onEscapeToChat();
      else props.onSelectLocalSpace(space.id);
      props.onClose();
    } else {
      void props.onUpdateLayout(switchPrimarySpace(props.layout(), space.id)).then((ok) => {
        if (ok) props.onClose();
      });
    }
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
        <If when={props.layoutError() || props.catalogError()}>
          {(message) => (
            <BannerNotice
              tone="warning"
              title={message()}
              actionLabel={tr('Retry')}
              onAction={props.onRetry}
            />
          )}
        </If>
        <If when={!props.layoutError()}>
          <InsetGroup
            header={tr('Mounted spaces')}
            headerTrailing={
              <View style={{ minHeight: spacing.rowMinHeight, marginVertical: -6 }}>
                <If when={removable().length > 0}>
                  <MenuButton
                    accessibilityLabel={tr('Remove') + ' · ' + tr('Mounted spaces')}
                    disabled={props.busy()}
                    class="disabled:opacity-40"
                    style={{
                      minHeight: spacing.rowMinHeight,
                      minWidth: spacing.rowMinHeight,
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'flex-end',
                      gap: 4,
                    }}
                    items={removable().map((space) => ({
                      id: removalId(space),
                      label: tr('Remove {name}', { name: spaceLabels().get(space.id)! }),
                      destructive: true,
                      icon: 'trash',
                    }))}
                    onSelect={({ id }) => {
                      const space = removable().find((candidate) => removalId(candidate) === id);
                      if (space && !props.busy())
                        void props.onUpdateLayout(unmountSpaceFromLayout(props.layout(), space.id));
                    }}
                  >
                    <Text style={{ ...type.subheadlineMedium, color: token('muted-foreground') }}>
                      {tr('Remove')}
                    </Text>
                    <Icon name="chevronDown" size={12} color={token('muted-foreground')} />
                  </MenuButton>
                </If>
              </View>
            }
          >
            {/* Remount when switching between a pressable row and a static checkmark. */}
            <Each of={props.layout().spaces} key={(s) => JSON.stringify([s.id, selected(s)])}>
              {(space, index) => {
                const isPrimary = () => selected(space());
                return (
                  <GroupRow
                    title={spaceLabels().get(space().id)!}
                    selected={isPrimary()}
                    divider={index() + 1 < props.layout().spaces.length}
                    trailing={
                      isPrimary() ? (
                        <Icon name="check" size={18} color={token('primary')} />
                      ) : undefined
                    }
                    disabled={props.busy()}
                    onPress={isPrimary() ? undefined : () => switchTo(space())}
                  />
                );
              }}
            </Each>
          </InsetGroup>

          <If when={!props.guest && !props.catalogError()}>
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
        </If>
      </Scroll>
    </ConversationSheet>
  );
}
