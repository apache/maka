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
  effect,
  reduceMotion,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type JSX,
  type PluginSurfaceRef,
  type WebViewRef,
} from 'nsh';
import {
  SpaceAssetAssembler,
  buildSpaceWebUrl,
  buildWebViewSpaceBridgeScript,
  encodeHostToWebViewBinary,
  encodeHostToWebViewMessage,
  type SpaceUiRuntime,
} from '../../../../packages/plugin-sdk/src/index.js';
import { Checkbox } from 'nsh/base';
import { host as nativeHost } from 'maka/host';
import type { SpaceMediaCommand } from '../../../../packages/plugin-sdk/src/rtc.js';
import type { Host } from './host';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { dispatchRoomModelShare } from './roomModelShare';
import { RoomPluginSurface } from './RoomPluginSurface';
import { SettingsSelect } from './SettingsPage';
import { Input } from './Workbench';
import { currentLocale, tr } from './locale';
import {
  CHAT_PACKAGE,
  createRoomMediaDispatcher,
  isLocalSpaceMessage,
  decodeBase64Bytes,
  encodeBase64Bytes,
  hasChatSpace,
  installCommunityRoomPlugin,
  mountSpaceInLayout,
  normalizeRoomLayout,
  switchPrimarySpace,
  toggleCompanionChatInLayout,
  unmountSpaceFromLayout,
  type InstalledRoomSpaceOption,
  type MediaPrompt,
  type RoomLayout,
} from './roomSpacesCore';
import type { CommunityPluginRepo } from './pluginSettingsState';
import {
  ActionButton,
  Button,
  C,
  PILL,
  bodyTextStyle,
  captionTextStyle,
  fontSizes,
  fontWeights,
  inputBorderRadius,
  inputTextStyle,
  lineWidth,
  motion,
  quietFocusStyle,
  radius,
  selectedRowStyle,
  stateLayer,
} from './ui';

export function CreateRoomSpaceSelector(props: {
  installed: () => readonly InstalledRoomSpaceOption[];
  selected: () => InstalledRoomSpaceOption | null;
  includeChat: () => boolean;
  onSelect(option: InstalledRoomSpaceOption | null): void;
  onIncludeChatChange(next: boolean): void;
}): JSX.Element {
  const options = () => props.installed();
  const isSelected = (option: InstalledRoomSpaceOption | null) => {
    const cur = props.selected();
    if (option === null) return cur === null;
    return cur !== null && cur.packageId === option.packageId && cur.spaceId === option.spaceId;
  };

  return (
    <View style={{ gap: 8 }}>
      <Text
        style={{
          fontSize: fontSizes.small,
          fontWeight: fontWeights.medium,
          color: C.secondary,
        }}
      >
        {tr('Initial space')}
      </Text>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <Button
          testID="create-room-space-chat"
          accessibilityLabel={tr('Chat')}
          onPress={() => props.onSelect(null)}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            height: 30,
            paddingHorizontal: 10,
            borderRadius: radius(8),
            borderWidth: lineWidth(),
            borderColor: isSelected(null) ? C.accent : C.line,
            backgroundColor: isSelected(null) ? stateLayer('selected') : C.raised,
          }}
          focusStyle={quietFocusStyle()}
        >
          <Icon
            name="conversation"
            size={13}
            color={isSelected(null) ? C.accentText : C.secondary}
          />
          <Text
            style={{
              ...captionTextStyle,
              color: isSelected(null) ? C.accentText : C.text,
              fontWeight: isSelected(null) ? fontWeights.semibold : fontWeights.regular,
            }}
          >
            {tr('Chat')}
          </Text>
        </Button>

        <Each of={options()} key={(item) => `${item.packageId}:${item.spaceId}`}>
          {(item) => {
            const active = () => isSelected(item());
            return (
              <Button
                testID={`create-room-space-${item().spaceId}`}
                accessibilityLabel={item().displayName}
                onPress={() => props.onSelect(item())}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  height: 30,
                  paddingHorizontal: 10,
                  borderRadius: radius(8),
                  borderWidth: lineWidth(),
                  borderColor: active() ? C.accent : C.line,
                  backgroundColor: active() ? stateLayer('selected') : C.raised,
                }}
                focusStyle={quietFocusStyle()}
              >
                <Icon name="mosaic" size={13} color={active() ? C.accentText : C.secondary} />
                <Text
                  style={{
                    ...captionTextStyle,
                    color: active() ? C.accentText : C.text,
                    fontWeight: active() ? fontWeights.semibold : fontWeights.regular,
                  }}
                >
                  {item().displayName}
                </Text>
              </Button>
            );
          }}
        </Each>
      </View>

      <If when={props.selected() !== null}>
        <Button
          testID="create-room-include-chat"
          accessibilityLabel={tr('Include chat drawer')}
          onPress={() => props.onIncludeChatChange(!props.includeChat())}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            paddingVertical: 4,
          }}
          focusStyle={quietFocusStyle()}
        >
          <Checkbox
            checked={props.includeChat()}
            onChange={(next) => props.onIncludeChatChange(Boolean(next))}
          />
          <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Include chat drawer')}</Text>
        </Button>
      </If>
    </View>
  );
}

export function RoomSpaceStage(props: {
  host: Host;
  roomId: string;
  spaceId: string;
  title: string;
  hasChatDrawer: boolean;
  chatDrawerOpen: () => boolean;
  onToggleChatDrawer(): void;
  onEscape(): void;
}): JSX.Element {
  const uiSource = signal<string | null>(null);
  const uiRuntime = signal<SpaceUiRuntime>('nsh');
  const webUrl = signal<string | undefined>(undefined);
  const webBridgeScript = signal<string | undefined>(undefined);
  const contentHash = signal<string | undefined>(undefined);
  const token = signal<string | null>(null);
  const dispatchRoomMedia = createRoomMediaDispatcher();
  const mediaPrompt = signal<(MediaPrompt & { finish(allowed: boolean): void }) | null>(null);
  const microphone = signal('');
  let mediaEnabled = false;
  const isGuest = signal(false);
  const isCommunity = signal(false);
  const connectError = signal<string | null>(null);
  const retrySeq = signal(0);
  const surfaceReady = signal(false);
  let surfaceRef: PluginSurfaceRef | null = null;
  let webViewRef: WebViewRef | null = null;
  let queuedMessages: unknown[] = [];
  let queuedBinaries: Uint8Array[] = [];
  let subscription: { close(): Promise<void> } | null = null;

  const disconnect = () => {
    token.set(null);
    untracked(mediaPrompt)?.finish(false);
    const closing = subscription;
    subscription = null;
    if (closing) void closing.close().catch((reason) => console.error(reason));
  };

  const forwardMediaEvents = async (activeToken: string) => {
    try {
      while (untracked(token) === activeToken) {
        const event = await nativeHost.nextMediaEvent(activeToken);
        if (event === null || untracked(token) !== activeToken) return;
        surfaceRef?.postMessage({ type: 'media_event', event });
      }
    } catch (reason) {
      if (untracked(token) !== activeToken) return;
      connectError.set(reason instanceof Error ? reason.message : String(reason));
      disconnect();
    }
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

  // Push host locale initially and whenever the user switches workbench language.
  effect(() => {
    const locale = currentLocale();
    if (!surfaceReady()) return;
    deliverMessage({ type: 'host_context', locale });
  });

  effect(() => {
    const roomId = props.roomId;
    const spaceId = props.spaceId;
    void retrySeq();
    let active = true;
    let registeredWebMountId: string | null = null;
    const assetAssembler = new SpaceAssetAssembler();
    batch(() => {
      uiSource.set(null);
      uiRuntime.set('nsh');
      webUrl.set(undefined);
      webBridgeScript.set(undefined);
      contentHash.set(undefined);
      token.set(null);
      isCommunity.set(false);
      connectError.set(null);
      surfaceReady.set(false);
    });
    queuedMessages = [];
    queuedBinaries = [];

    void (async () => {
      try {
        const stream = await props.host.subscribe('agent', 'roomSpaceConnect', {
          roomId,
          spaceId,
        });
        if (!active) {
          await stream.close().catch(() => {});
          return;
        }
        subscription = stream;
        let closedReason: string | null = null;
        while (active) {
          const frame = await stream.next();
          if (!active) break;
          if (!frame) {
            closedReason = tr('Connection to room space closed.');
            break;
          }
          if (frame.kind === 'asset') {
            assetAssembler.push({
              path: frame.path,
              data: frame.data,
              chunkIndex: frame.chunkIndex,
              chunkCount: frame.chunkCount,
            });
          } else if (frame.kind === 'connected') {
            mediaEnabled = frame.capabilities.includes('media');
            const runtime: SpaceUiRuntime = frame.uiRuntime === 'webview' ? 'webview' : 'nsh';
            const community = Boolean(frame.isCommunity);
            let nextWebUrl: string | undefined;
            let nextBridgeScript: string | undefined;
            if (runtime === 'webview') {
              const entry = frame.uiEntry || 'index.html';
              const stagedAssets = assetAssembler.finalize();
              assetAssembler.clear();
              if (!Object.hasOwn(stagedAssets, entry) && frame.uiSource) {
                stagedAssets[entry] = encodeBase64Bytes(new TextEncoder().encode(frame.uiSource));
              }
              if (registeredWebMountId) {
                nativeHost.unregisterSpaceWebAssets(registeredWebMountId);
              }
              const mountId = nativeHost.registerSpaceWebAssets(spaceId, entry, stagedAssets);
              registeredWebMountId = mountId;
              nextWebUrl = buildSpaceWebUrl(mountId, entry);
              nextBridgeScript = buildWebViewSpaceBridgeScript({
                locale: untracked(currentLocale),
                spaceId,
                roomId,
                runtime: 'webview',
                isCommunity: community,
              });
            } else if (registeredWebMountId) {
              nativeHost.unregisterSpaceWebAssets(registeredWebMountId);
              registeredWebMountId = null;
            }
            batch(() => {
              token.set(frame.token);
              uiRuntime.set(runtime);
              webUrl.set(nextWebUrl);
              webBridgeScript.set(nextBridgeScript);
              uiSource.set(frame.uiSource);
              contentHash.set(frame.contentHash);
              isGuest.set(Boolean(frame.isGuest));
              isCommunity.set(community);
              connectError.set(null);
            });
          } else if (frame.kind === 'message') {
            if (isLocalSpaceMessage(frame.payload)) continue;
            if (!deliverMessage(frame.payload)) {
              queuedMessages.push(frame.payload);
            }
          } else if (frame.kind === 'binary') {
            const bytes = decodeBase64Bytes(frame.data);
            if (!deliverBinary(bytes)) {
              queuedBinaries.push(bytes);
            }
          } else if (frame.kind === 'error') {
            closedReason = frame.message;
            break;
          } else if (frame.kind === 'closed') {
            closedReason = frame.reason ?? tr('Connection to room space closed.');
            break;
          }
        }
        if (active) {
          batch(() => {
            disconnect();
            if (!connectError()) {
              connectError.set(closedReason ?? tr('Connection to room space closed.'));
            }
          });
        }
      } catch (reason) {
        if (active) {
          batch(() => {
            disconnect();
            connectError.set(reason instanceof Error ? reason.message : String(reason));
          });
        }
      }
    })();

    cleanup(() => {
      active = false;
      if (registeredWebMountId) {
        nativeHost.unregisterSpaceWebAssets(registeredWebMountId);
        registeredWebMountId = null;
      }
      disconnect();
    });
  });

  const handleMedia = async (
    activeToken: string,
    requestId: string,
    command: SpaceMediaCommand,
  ) => {
    const reply = (fields: { result: unknown } | { error: string }) => {
      if (untracked(token) === activeToken) {
        surfaceRef?.postMessage({ type: 'media_result', requestId, ...fields });
      }
    };
    const send = (command: SpaceMediaCommand) => {
      if (untracked(token) !== activeToken) throw new Error(tr('Room space is disconnected.'));
      return nativeHost.roomMedia(activeToken, command);
    };
    try {
      if (!mediaEnabled) throw new Error('Room space does not support media');
      const result = await dispatchRoomMedia(command, send, (prompt) => {
        if (untracked(token) !== activeToken) throw new Error(tr('Room space is disconnected.'));
        if (prompt.selected && !prompt.devices?.some(({ id }) => id === prompt.selected)) {
          throw new Error(tr('Selected microphone (disconnected)'));
        }
        microphone.set(prompt.selected ?? '');
        return new Promise((resolve) => {
          mediaPrompt.set({
            ...prompt,
            finish(allowed) {
              resolve(allowed ? untracked(microphone) : null);
              mediaPrompt.set(null);
            },
          });
        });
      });
      reply({ result });
    } catch (error) {
      reply({ error: error instanceof Error ? error.message : String(error) });
    }
  };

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

  const handleGuestMessage = (payload: unknown) => {
    const activeToken = untracked(token);
    if (!activeToken) {
      const msg = tr('Room space is disconnected.');
      notifyActionFailure(payload, msg);
      connectError.set(msg);
      return;
    }
    const request = payload as {
      type?: unknown;
      requestId?: unknown;
      command?: SpaceMediaCommand;
    } | null;
    if (request?.type === 'media') {
      if (typeof request.requestId === 'string' && request.command) {
        void handleMedia(activeToken, request.requestId, request.command);
      }
      return;
    }
    void props.host
      .query('agent', 'roomSpaceSend', {
        kind: 'message',
        token: activeToken,
        payload,
      })
      .catch((reason) => {
        if (untracked(token) !== activeToken) return;
        const msg = reason instanceof Error ? reason.message : String(reason);
        notifyActionFailure(payload, msg);
        connectError.set(msg);
        disconnect();
      });
  };

  const handleGuestBinary = (bytes: Uint8Array) => {
    const activeToken = untracked(token);
    if (!activeToken) return;
    void props.host
      .query('agent', 'roomSpaceSend', {
        kind: 'binary',
        token: activeToken,
        data: encodeBase64Bytes(bytes),
      })
      .catch(() => {
        // Best-effort datagrams drop silently; disconnect is surfaced via stream/reliable path.
      });
  };

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: C.background }}>
      <If
        when={uiSource() !== null && connectError() === null}
        else={
          <View
            style={{
              flex: 1,
              alignItems: 'center',
              justifyContent: 'center',
              padding: 24,
              gap: 10,
            }}
          >
            <If
              when={connectError()}
              else={
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  <LoadingIndicator />
                  <Text style={{ ...captionTextStyle, color: C.secondary }}>
                    {tr('Loading room space…')}
                  </Text>
                </View>
              }
            >
              {(err) => (
                <View
                  style={{
                    maxWidth: 420,
                    padding: 16,
                    gap: 10,
                    borderRadius: radius(10),
                    backgroundColor: C.surface,
                    borderWidth: lineWidth(),
                    borderColor: C.line,
                  }}
                >
                  <Text
                    style={{ ...bodyTextStyle, color: C.text, fontWeight: fontWeights.semibold }}
                  >
                    {props.title}
                  </Text>
                  <Text style={{ ...captionTextStyle, color: C.danger }}>{err()}</Text>
                  <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 8 }}>
                    <ActionButton
                      label={tr('Retry')}
                      tone="primary"
                      onPress={() => {
                        connectError.set(null);
                        retrySeq.set(retrySeq() + 1);
                      }}
                    />
                    <ActionButton
                      label={tr('Back to chat')}
                      tone="default"
                      onPress={props.onEscape}
                    />
                  </View>
                </View>
              )}
            </If>
          </View>
        }
      >
        <RoomPluginSurface
          spaceId={props.spaceId}
          mediaScope={token() ?? undefined}
          title={props.title}
          trustBadge={isGuest() ? tr('Guest CAS') : tr('Host')}
          communityBadge={isCommunity() ? tr('Community plugin') : undefined}
          uiRuntime={uiRuntime()}
          source={uiSource() ?? ''}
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
            const activeToken = untracked(token);
            if (mediaEnabled && activeToken) void forwardMediaEvents(activeToken);
            handleGuestMessage({ type: 'ready' });
          }}
          onModelShare={(request) =>
            dispatchRoomModelShare(props.host, request, () => untracked(token))
          }
          onMessage={handleGuestMessage}
          onBinary={handleGuestBinary}
          onError={(message) => {
            connectError.set(message);
            disconnect();
          }}
          onEscape={props.onEscape}
          escapeLabel={props.hasChatDrawer ? tr('Back to chat') : tr('Close')}
          capsuleActions={
            props.hasChatDrawer ? (
              <ActionButton
                label={tr('Chat')}
                tone={props.chatDrawerOpen() ? 'default' : 'quiet'}
                selected={props.chatDrawerOpen()}
                onPress={props.onToggleChatDrawer}
              />
            ) : undefined
          }
        />
      </If>
      <If when={mediaPrompt()}>
        {(prompt) => (
          <ModalDialog size="alert" role="alertdialog" onCancel={() => prompt().finish(false)}>
            <DialogHeader
              title={
                prompt().kind === 'audio'
                  ? tr('Share your microphone with this room?')
                  : tr('Share your camera with this room?')
              }
              detail={props.title}
              wrapTitle
            />
            <If when={prompt().devices}>
              {(devices) => (
                <SettingsSelect
                  flush
                  label={tr('Microphone')}
                  value={microphone()}
                  choices={[
                    { value: '', title: tr('Follow system input') },
                    ...devices().map(({ id, name }) => ({ value: id, title: name })),
                  ]}
                  change={(value) => microphone.set(value)}
                />
              )}
            </If>
            <DialogFooter>
              <ActionButton
                label={tr('Deny')}
                tone="default"
                onPress={() => prompt().finish(false)}
              />
              <ActionButton
                label={tr('Allow once')}
                tone="primary"
                onPress={() => prompt().finish(true)}
              />
            </DialogFooter>
          </ModalDialog>
        )}
      </If>
    </View>
  );
}

export function RoomSpacesModal(props: {
  open: () => boolean;
  onClose(): void;
  host: Host;
  guest: boolean;
  layout: () => RoomLayout;
  installed: () => readonly InstalledRoomSpaceOption[];
  escapedFromSpace?: () => boolean;
  onReturnToSpace?: () => void;
  chatDrawerOpen: () => boolean;
  onToggleChatDrawer(): void;
  onUpdateLayout(next: RoomLayout): Promise<void>;
  onRefreshInstalled(): Promise<void>;
}): JSX.Element {
  const tab = signal<'room' | 'discover'>('room');
  const busy = signal(false);
  const error = signal('');
  const search = signal('');
  const discoverRows = signal<CommunityPluginRepo[]>([]);
  const discoverBusy = signal(false);
  const discoverError = signal('');
  const installingRepo = signal<string | null>(null);
  let discoverGeneration = 0;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;

  const clearTimer = () => {
    if (searchTimer !== null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
  };
  cleanup(clearTimer);

  const loadDiscover = async (term: string) => {
    const ticket = ++discoverGeneration;
    discoverBusy.set(true);
    discoverError.set('');
    try {
      const page = await nativeHost.communityRoomPlugins(term.trim(), 1, currentLocale());
      if (ticket !== discoverGeneration) return;
      discoverRows.set(page.repositories);
    } catch (reason) {
      if (ticket !== discoverGeneration) return;
      discoverError.set(
        String(reason).includes('GitHub rate limit')
          ? tr('GitHub rate limit reached. Try again later.')
          : String(reason),
      );
    } finally {
      if (ticket === discoverGeneration) discoverBusy.set(false);
    }
  };

  effect(() => {
    if (!props.open() || tab() !== 'discover') return;
    const term = search();
    clearTimer();
    if (term.trim()) {
      searchTimer = setTimeout(() => {
        searchTimer = null;
        void loadDiscover(term);
      }, 380);
    } else {
      void loadDiscover('');
    }
  });

  const applyLayout = async (next: RoomLayout) => {
    if (busy() || props.guest) return;
    busy.set(true);
    error.set('');
    try {
      await props.onUpdateLayout(next);
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };

  const installRepo = async (repo: CommunityPluginRepo) => {
    if (installingRepo() || props.guest) return;
    installingRepo.set(repo.name);
    discoverError.set('');
    try {
      await installCommunityRoomPlugin(props.host, repo.name);
      await props.onRefreshInstalled();
    } catch (reason) {
      discoverError.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      installingRepo.set(null);
    }
  };

  const normalizedLayout = () => normalizeRoomLayout(props.layout());
  const installedById = () => {
    const map = new Map<string, InstalledRoomSpaceOption>();
    for (const item of props.installed()) {
      map.set(`${item.packageId}:${item.spaceId}`, item);
    }
    return map;
  };
  const installedPackageIds = () => new Set(props.installed().map((item) => item.packageId));
  const unmountedInstalled = () => {
    const mountedKeys = new Set(normalizedLayout().spaces.map((s) => `${s.package}:${s.entry}`));
    return props
      .installed()
      .filter((item) => !mountedKeys.has(`${item.packageId}:${item.spaceId}`));
  };

  const labelForSpace = (pkg: string, entry: string, id: string) => {
    if (pkg === CHAT_PACKAGE) return tr('Chat');
    return installedById().get(`${pkg}:${entry}`)?.displayName ?? id;
  };

  return (
    <ModalDialog open={props.open()} size="editor" onCancel={props.onClose}>
      <DialogHeader
        title={tr('Room spaces')}
        trailing={
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <Button
              testID="room-spaces-tab-room"
              accessibilityLabel={tr('This room')}
              onPress={() => tab.set('room')}
              style={{
                height: 26,
                paddingHorizontal: 10,
                borderRadius: radius(PILL),
                backgroundColor: tab() === 'room' ? stateLayer('selected') : 'transparent',
                borderWidth: lineWidth(),
                borderColor: tab() === 'room' ? C.accent : C.lineSoft,
              }}
              focusStyle={quietFocusStyle()}
            >
              <Text
                style={{
                  ...captionTextStyle,
                  color: tab() === 'room' ? C.accentText : C.secondary,
                  fontWeight: tab() === 'room' ? fontWeights.semibold : fontWeights.regular,
                }}
              >
                {tr('This room')}
              </Text>
            </Button>
            <If when={!props.guest}>
              <Button
                testID="room-spaces-tab-discover"
                accessibilityLabel={tr('Discover')}
                onPress={() => tab.set('discover')}
                style={{
                  height: 26,
                  paddingHorizontal: 10,
                  borderRadius: radius(PILL),
                  backgroundColor: tab() === 'discover' ? stateLayer('selected') : 'transparent',
                  borderWidth: lineWidth(),
                  borderColor: tab() === 'discover' ? C.accent : C.lineSoft,
                }}
                focusStyle={quietFocusStyle()}
              >
                <Text
                  style={{
                    ...captionTextStyle,
                    color: tab() === 'discover' ? C.accentText : C.secondary,
                    fontWeight: tab() === 'discover' ? fontWeights.semibold : fontWeights.regular,
                  }}
                >
                  {tr('Discover')}
                </Text>
              </Button>
            </If>
          </View>
        }
      />

      <If when={tab() === 'room'}>
        <Scroll style={{ maxHeight: 400 }}>
          <View style={{ gap: 14, paddingVertical: 4 }}>
            <View style={{ gap: 6 }}>
              <Text
                style={{
                  fontSize: fontSizes.small,
                  fontWeight: fontWeights.medium,
                  color: C.secondary,
                }}
              >
                {tr('Mounted spaces')}
              </Text>
              <Each of={normalizedLayout().spaces} key={(s) => s.id}>
                {(space) => {
                  const isPrimary = () => normalizedLayout().primary === space().id;
                  const canRemove = () =>
                    !props.guest && normalizedLayout().spaces.length > 1 && !isPrimary();
                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 10,
                        paddingHorizontal: 12,
                        paddingVertical: 9,
                        borderRadius: radius(10),
                        borderWidth: lineWidth(),
                        borderColor: isPrimary() ? C.accent : C.line,
                        ...(isPrimary() ? selectedRowStyle() : { backgroundColor: C.surface }),
                      }}
                    >
                      <Icon
                        name={space().package === CHAT_PACKAGE ? 'conversation' : 'mosaic'}
                        size={15}
                        color={isPrimary() ? C.accentText : C.secondary}
                      />
                      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                        <Text
                          style={{
                            ...bodyTextStyle,
                            color: C.text,
                            fontWeight: fontWeights.medium,
                          }}
                        >
                          {labelForSpace(space().package, space().entry, space().id)}
                        </Text>
                        <Text style={{ ...captionTextStyle, color: C.secondary }}>
                          {space().package}
                        </Text>
                      </View>
                      <If
                        when={isPrimary()}
                        else={
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                            <If when={!props.guest}>
                              <ActionButton
                                label={tr('Switch')}
                                tone="default"
                                disabled={busy()}
                                onPress={() =>
                                  void applyLayout(
                                    switchPrimarySpace(normalizedLayout(), space().id),
                                  )
                                }
                              />
                            </If>
                            <If when={canRemove()}>
                              <ActionButton
                                label={tr('Remove')}
                                icon="trash"
                                iconOnly
                                tone="quiet"
                                disabled={busy()}
                                onPress={() =>
                                  void applyLayout(
                                    unmountSpaceFromLayout(normalizedLayout(), space().id),
                                  )
                                }
                              />
                            </If>
                          </View>
                        }
                      >
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                          <If when={Boolean(props.escapedFromSpace?.() && props.onReturnToSpace)}>
                            <ActionButton
                              label={tr('Return')}
                              tone="primary"
                              onPress={() => {
                                props.onReturnToSpace?.();
                                props.onClose();
                              }}
                            />
                          </If>
                          <View
                            style={{
                              paddingHorizontal: 8,
                              paddingVertical: 2,
                              borderRadius: radius(PILL),
                              backgroundColor: stateLayer('selected'),
                            }}
                          >
                            <Text
                              style={{
                                fontSize: fontSizes.small,
                                fontWeight: fontWeights.medium,
                                color: C.accentText,
                              }}
                            >
                              {tr('Active')}
                            </Text>
                          </View>
                        </View>
                      </If>
                    </View>
                  );
                }}
              </Each>
            </View>

            <If when={normalizedLayout().primary !== 'chat'}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  paddingHorizontal: 12,
                  paddingVertical: 9,
                  borderRadius: radius(10),
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                  backgroundColor: C.surface,
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Chat drawer')}</Text>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <If
                    when={hasChatSpace(normalizedLayout())}
                    else={
                      <If when={!props.guest}>
                        <ActionButton
                          label={tr('Add chat')}
                          tone="default"
                          disabled={busy()}
                          onPress={() =>
                            void applyLayout(toggleCompanionChatInLayout(normalizedLayout(), true))
                          }
                        />
                      </If>
                    }
                  >
                    <ActionButton
                      label={props.chatDrawerOpen() ? tr('Hide') : tr('Show')}
                      tone="default"
                      onPress={props.onToggleChatDrawer}
                    />
                  </If>
                </View>
              </View>
            </If>

            <If when={!props.guest}>
              <View style={{ gap: 6 }}>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                  }}
                >
                  <Text
                    style={{
                      fontSize: fontSizes.small,
                      fontWeight: fontWeights.medium,
                      color: C.secondary,
                    }}
                  >
                    {tr('Installed room plugins')}
                  </Text>
                  <ActionButton
                    label={tr('Browse community')}
                    tone="quiet"
                    onPress={() => tab.set('discover')}
                  />
                </View>

                <If
                  when={unmountedInstalled().length > 0}
                  else={
                    <Text style={{ ...captionTextStyle, color: C.secondary }}>
                      {props.installed().length === 0
                        ? tr('No room plugins installed yet.')
                        : tr('All installed room plugins are mounted in this room.')}
                    </Text>
                  }
                >
                  <Each of={unmountedInstalled()} key={(opt) => `${opt.packageId}:${opt.spaceId}`}>
                    {(opt) => (
                      <View
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 10,
                          paddingHorizontal: 12,
                          paddingVertical: 9,
                          borderRadius: radius(10),
                          borderWidth: lineWidth(),
                          borderColor: C.lineSoft,
                          backgroundColor: C.surface,
                        }}
                      >
                        <Icon name="mosaic" size={15} color={C.secondary} />
                        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                          <Text
                            style={{
                              ...bodyTextStyle,
                              color: C.text,
                              fontWeight: fontWeights.medium,
                            }}
                          >
                            {opt().displayName}
                          </Text>
                          <If when={opt().description}>
                            <Text style={{ ...captionTextStyle, color: C.secondary }}>
                              {opt().description}
                            </Text>
                          </If>
                        </View>
                        <ActionButton
                          label={tr('Add to room')}
                          tone="primary"
                          disabled={busy()}
                          onPress={() =>
                            void applyLayout(mountSpaceInLayout(normalizedLayout(), opt(), true))
                          }
                        />
                      </View>
                    )}
                  </Each>
                </If>
              </View>
            </If>

            <If when={error()}>
              <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
            </If>
          </View>
        </Scroll>
      </If>

      <If when={tab() === 'discover'}>
        <View style={{ gap: 10 }}>
          <Input
            accessibilityLabel={tr('Search room plugins')}
            placeholder={tr('Search room plugins…')}
            value={search()}
            onChange={({ value }) => search.set(value)}
            style={{
              ...inputTextStyle,
              color: C.text,
              backgroundColor: C.raised,
              borderWidth: lineWidth(),
              borderColor: C.line,
              borderRadius: inputBorderRadius(),
              padding: 9,
            }}
            focusStyle={{ borderColor: C.accent }}
          />
          <If when={discoverError()}>
            <Text style={{ ...captionTextStyle, color: C.danger }}>{discoverError()}</Text>
          </If>
          <Scroll style={{ maxHeight: 350 }}>
            <If
              when={!discoverBusy() || discoverRows().length > 0}
              else={
                <View
                  style={{
                    gap: 8,
                    paddingVertical: 12,
                    animationName: reduceMotion() ? 'none' : 'pulse',
                    animationDuration: motion.pulse,
                    animationTimingFunction: 'ease-in-out',
                    animationIterationCount: 'infinite',
                    animationFrameRate: 30,
                  }}
                >
                  <View
                    style={{ height: 48, borderRadius: radius(10), backgroundColor: C.surface }}
                  />
                  <View
                    style={{ height: 48, borderRadius: radius(10), backgroundColor: C.surface }}
                  />
                </View>
              }
            >
              <View style={{ gap: 8 }}>
                <If
                  when={discoverRows().length > 0}
                  else={
                    <Text style={{ ...captionTextStyle, color: C.secondary, paddingVertical: 12 }}>
                      {tr('No room plugins found.')}
                    </Text>
                  }
                >
                  <Each of={discoverRows()} key={(repo) => repo.name}>
                    {(repo) => {
                      const alreadyInstalled = () =>
                        Boolean(repo().id && installedPackageIds().has(repo().id!));
                      const isInstalling = () => installingRepo() === repo().name;
                      return (
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 10,
                            paddingHorizontal: 12,
                            paddingVertical: 10,
                            borderRadius: radius(10),
                            borderWidth: lineWidth(),
                            borderColor: C.lineSoft,
                            backgroundColor: C.surface,
                          }}
                        >
                          <Icon name="mosaic" size={16} color={C.accentText} />
                          <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
                            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                              <Text
                                style={{
                                  ...bodyTextStyle,
                                  color: C.text,
                                  fontWeight: fontWeights.medium,
                                }}
                              >
                                {repo().title || repo().name}
                              </Text>
                              <If when={repo().version}>
                                <Text style={{ ...captionTextStyle, color: C.secondary }}>
                                  {`v${String(repo().version).replace(/^v/i, '')}`}
                                </Text>
                              </If>
                            </View>
                            <If when={repo().description}>
                              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                                {repo().description}
                              </Text>
                            </If>
                          </View>
                          <ActionButton
                            label={
                              isInstalling()
                                ? tr('Installing…')
                                : alreadyInstalled()
                                  ? tr('Installed')
                                  : tr('Install')
                            }
                            tone={alreadyInstalled() ? 'default' : 'primary'}
                            loading={isInstalling()}
                            disabled={
                              !repo().installable || installingRepo() !== null || alreadyInstalled()
                            }
                            onPress={() => void installRepo(repo())}
                          />
                        </View>
                      );
                    }}
                  </Each>
                </If>
              </View>
            </If>
          </Scroll>
        </View>
      </If>

      <DialogFooter>
        <ActionButton label={tr('Done')} tone="primary" onPress={props.onClose} />
      </DialogFooter>
    </ModalDialog>
  );
}
