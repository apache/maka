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
import { InlineCallout } from './Feedback';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { dispatchRoomModelShare } from './roomModelShare';
import { RoomPluginSurface } from './RoomPluginSurface';
import { SettingsSearch, SettingsSelect } from './SettingsPage';
import { currentLocale, tr } from './locale';
import {
  CHAT_PACKAGE,
  communityRoomAction,
  createRoomMediaDispatcher,
  createRoomSpaceViewEvents,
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
import { formatVersionLabel, formatVersionTransition } from './pluginLifecycle';
import { communityProblem, searchCommunity, type CommunityPluginRepo } from './community';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  PILL,
  SegmentedControl,
  darkBackground,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSelectedRowStyle,
  resolveSurfaceStatusForeground,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

export function CreateRoomSpaceSelector(props: {
  installed: () => readonly InstalledRoomSpaceOption[];
  selected: () => InstalledRoomSpaceOption | null;
  includeChat: () => boolean;
  onSelect(option: InstalledRoomSpaceOption | null): void;
  onIncludeChatChange(next: boolean): void;
}): JSX.Element {
  const theme = () => useResolvedTheme();
  const options = () => props.installed();
  const isSelected = (option: InstalledRoomSpaceOption | null) => {
    const cur = props.selected();
    if (option === null) return cur === null;
    return cur !== null && cur.packageId === option.packageId && cur.spaceId === option.spaceId;
  };
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const chipFg = (active: boolean) => {
    const t = theme();
    const modal = t.surfaces.modal;
    const baseBg = active
      ? resolveOpaqueLayer(modal.states.selected, modal.background)
      : t.colors.raised;
    const hoverBg = resolveOpaqueLayer(modal.states.hover, baseBg);
    const pressBg = resolveOpaqueLayer(modal.states.press, baseBg);
    const ctx = { dark: darkBackground(baseBg), highContrast: t.highContrast };
    return {
      icon: resolveReadableToneAcross(
        active ? t.colors.accentText : t.colors.secondary,
        [baseBg, hoverBg, pressBg],
        ctx,
      ),
      label: resolveReadableToneAcross(
        active ? t.colors.accentText : t.colors.text,
        [baseBg, hoverBg, pressBg],
        ctx,
      ),
    };
  };

  return (
    <View style={{ gap: 8 }}>
      <Text
        style={{
          fontSize: FONT_SIZES.small,
          fontWeight: FONT_WEIGHTS.medium,
          color: theme().surfaces.modal.foregrounds.secondary,
        }}
      >
        {tr('Initial space')}
      </Text>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <Button
          emphasis="quiet"
          testID="create-room-space-chat"
          accessibilityLabel={tr('Chat')}
          selected={isSelected(null)}
          onPress={() => props.onSelect(null)}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            height: 30,
            minHeight: 30,
            paddingHorizontal: 10,
            paddingVertical: 0,
            borderRadius: resolveThemeNominalRadius(theme(), 8),
            borderWidth: theme().geometry.lineWidth,
            borderColor: isSelected(null) ? theme().colors.accent : theme().colors.line,
            backgroundColor: isSelected(null)
              ? theme().surfaces.modal.states.selected
              : theme().colors.raised,
          }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon name="conversation" size={13} color={chipFg(isSelected(null)).icon} />
          <Text
            style={{
              ...captionStyle(),
              color: chipFg(isSelected(null)).label,
              fontWeight: isSelected(null) ? FONT_WEIGHTS.semibold : FONT_WEIGHTS.regular,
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
                emphasis="quiet"
                testID={`create-room-space-${item().spaceId}`}
                accessibilityLabel={item().displayName}
                selected={active()}
                onPress={() => props.onSelect(item())}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  height: 30,
                  minHeight: 30,
                  paddingHorizontal: 10,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: active() ? theme().colors.accent : theme().colors.line,
                  backgroundColor: active()
                    ? theme().surfaces.modal.states.selected
                    : theme().colors.raised,
                }}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <Icon name="mosaic" size={13} color={chipFg(active()).icon} />
                <Text
                  style={{
                    ...captionStyle(),
                    color: chipFg(active()).label,
                    fontWeight: active() ? FONT_WEIGHTS.semibold : FONT_WEIGHTS.regular,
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
          emphasis="quiet"
          testID="create-room-include-chat"
          accessibilityLabel={tr('Include chat drawer')}
          onPress={() => props.onIncludeChatChange(!props.includeChat())}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            gap: 8,
            paddingVertical: 4,
          }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Checkbox
            checked={props.includeChat()}
            onChange={(next) => props.onIncludeChatChange(Boolean(next))}
          />
          <Text style={{ ...captionStyle(), color: theme().colors.text }}>
            {tr('Include chat drawer')}
          </Text>
        </Button>
      </If>
    </View>
  );
}

export function RoomSpaceStage(props: {
  host: Host;
  roomId: string;
  spaceId: string;
  packageRevision: string | undefined;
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
  let closeStream: (() => void) | null = null;

  const disconnect = () => {
    token.set(null);
    untracked(mediaPrompt)?.finish(false);
    surfaceReady.set(false);
    surfaceRef = null;
    webViewRef = null;
    closeStream?.();
    closeStream = null;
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
    // Inventory may arrive after connect. Only a change to a known revision requires a new stream.
    let connectedRevision = untracked(() => props.packageRevision);
    effect(() => {
      const revision = props.packageRevision;
      if (connectedRevision === undefined) connectedRevision = revision;
      else if (revision !== connectedRevision) retrySeq.update((n) => n + 1);
    });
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
          await stream.close().catch((reason) => console.error(reason));
          return;
        }
        closeStream = () => {
          active = false;
          void stream.close().catch((reason) => console.error(reason));
        };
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
            connectError.set(closedReason ?? tr('Connection to room space closed.'));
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

  const renderSurface = (activeToken: string) => {
    const events = createRoomSpaceViewEvents(activeToken, {
      currentToken: () => untracked(token),
      send: (input) => props.host.query('agent', 'roomSpaceSend', input),
      deliverMessage(payload) {
        if (!deliverMessage(payload)) queuedMessages.push(payload);
      },
      setReady(ready) {
        surfaceReady.set(ready);
        if (!ready) return;
        flushQueued();
        if (mediaEnabled) void forwardMediaEvents(activeToken);
      },
      onMedia: (requestId, command) => void handleMedia(activeToken, requestId, command),
      onError(message) {
        connectError.set(message);
        disconnect();
      },
    });
    return (
      <RoomPluginSurface
        spaceId={props.spaceId}
        mediaScope={activeToken}
        title={props.title}
        trustBadge={isGuest() ? tr('Guest CAS') : tr('Host')}
        communityBadge={isCommunity() ? tr('Community plugin') : undefined}
        uiRuntime={uiRuntime()}
        source={uiSource() ?? ''}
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
        onModelShare={(request) =>
          dispatchRoomModelShare(props.host, request, () =>
            events.isCurrent() ? activeToken : null,
          )
        }
        onEscape={props.onEscape}
        escapeLabel={props.hasChatDrawer ? tr('Back to chat') : tr('Close')}
        capsuleActions={
          props.hasChatDrawer ? (
            <Button
              size="sm"
              label={tr('Chat')}
              emphasis={props.chatDrawerOpen() ? 'default' : 'quiet'}
              selected={props.chatDrawerOpen()}
              onPress={props.onToggleChatDrawer}
            />
          ) : undefined
        }
      />
    );
  };

  const theme = () => useResolvedTheme();
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: theme().colors.background }}>
      <If
        when={connectError() === null ? token() : null}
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
                  <Text style={{ ...captionStyle(), color: theme().colors.secondary }}>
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
                    borderRadius: resolveThemeNominalRadius(theme(), 10),
                    backgroundColor: theme().colors.surface,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.line,
                  }}
                >
                  <Text
                    style={{
                      ...bodyStyle(),
                      color: theme().colors.text,
                      fontWeight: FONT_WEIGHTS.semibold,
                    }}
                  >
                    {props.title}
                  </Text>
                  <Text
                    style={{
                      ...captionStyle(),
                      color: resolveSurfaceStatusForeground(theme(), 'group', 'danger'),
                    }}
                  >
                    {err()}
                  </Text>
                  <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 8 }}>
                    <Button
                      size="sm"
                      label={tr('Retry')}
                      emphasis="primary"
                      onPress={() => {
                        retrySeq.update((n) => n + 1);
                      }}
                    />
                    <Button
                      size="sm"
                      label={tr('Back to chat')}
                      emphasis="default"
                      onPress={props.onEscape}
                    />
                  </View>
                </View>
              )}
            </If>
          </View>
        }
      >
        {(current) => renderSurface(current())}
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
              <Button
                size="sm"
                label={tr('Deny')}
                emphasis="quiet"
                onPress={() => prompt().finish(false)}
              />
              <Button
                size="sm"
                label={tr('Allow once')}
                emphasis="primary"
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
  installedError: () => string;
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
      const page = await searchCommunity(
        term.trim(),
        1,
        currentLocale(),
        'room',
        props.host.communityRelease,
      );
      if (ticket !== discoverGeneration) return;
      discoverRows.set(page.repositories);
    } catch (reason) {
      if (ticket !== discoverGeneration) return;
      discoverError.set(communityProblem(reason, tr));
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

  const theme = () => useResolvedTheme();
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const activeBadgeFg = () => {
    const t = theme();
    const bg = resolveOpaqueLayer(t.surfaces.modal.states.selected, t.surfaces.modal.background);
    return resolveReadableToneForeground(t.colors.accentText, bg, {
      dark: darkBackground(bg),
      highContrast: t.highContrast,
    });
  };
  const modalDanger = () => resolveSurfaceStatusForeground(theme(), 'modal', 'danger');
  const tabOptions = () =>
    (props.guest
      ? [{ value: 'room' as const, label: tr('This room'), testID: 'room-spaces-tab-room' }]
      : [
          { value: 'room' as const, label: tr('This room'), testID: 'room-spaces-tab-room' },
          { value: 'discover' as const, label: tr('Discover'), testID: 'room-spaces-tab-discover' },
        ]) as readonly { value: 'room' | 'discover'; label: string; testID: string }[];

  return (
    <ModalDialog open={props.open()} size="editor" onCancel={props.onClose}>
      <DialogHeader
        title={tr('Room spaces')}
        trailing={
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <SegmentedControl
              size="sm"
              accessibilityLabel={tr('Room spaces')}
              options={tabOptions()}
              value={tab()}
              onChange={(next) => tab.set(next)}
            />
            <DialogClose onPress={props.onClose} />
          </View>
        }
      />

      <If when={props.installedError()}>
        <InlineCallout
          message={props.installedError()}
          action={{ label: tr('Retry'), onPress: () => void props.onRefreshInstalled() }}
        />
      </If>
      <If when={tab() === 'room'}>
        <Scroll style={{ maxHeight: 400 }}>
          <View style={{ gap: 14, paddingVertical: 4 }}>
            <View style={{ gap: 6 }}>
              <Text
                style={{
                  fontSize: FONT_SIZES.small,
                  fontWeight: FONT_WEIGHTS.medium,
                  color: theme().surfaces.modal.foregrounds.secondary,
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
                        borderRadius: resolveThemeNominalRadius(theme(), 10),
                        borderWidth: theme().geometry.lineWidth,
                        borderColor: isPrimary() ? theme().colors.accent : theme().colors.line,
                        ...(isPrimary()
                          ? resolveSelectedRowStyle(theme(), 'modal')
                          : { backgroundColor: theme().surfaces.group.background }),
                      }}
                    >
                      <Icon
                        name={space().package === CHAT_PACKAGE ? 'conversation' : 'mosaic'}
                        size={15}
                        color={isPrimary() ? activeBadgeFg() : theme().colors.secondary}
                      />
                      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                        <Text
                          style={{
                            ...bodyStyle(),
                            color: theme().colors.text,
                            fontWeight: FONT_WEIGHTS.medium,
                          }}
                        >
                          {labelForSpace(space().package, space().entry, space().id)}
                        </Text>
                        <Text style={{ ...captionStyle(), color: theme().colors.secondary }}>
                          {space().package}
                        </Text>
                      </View>
                      <If
                        when={isPrimary()}
                        else={
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                            <If when={!props.guest}>
                              <Button
                                size="sm"
                                label={tr('Switch')}
                                emphasis="default"
                                disabled={busy()}
                                onPress={() =>
                                  void applyLayout(
                                    switchPrimarySpace(normalizedLayout(), space().id),
                                  )
                                }
                              />
                            </If>
                            <If when={canRemove()}>
                              <IconButton
                                size="sm"
                                icon="trash"
                                label={tr('Remove')}
                                emphasis="quiet"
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
                            <Button
                              size="sm"
                              label={tr('Return')}
                              emphasis="primary"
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
                              borderRadius: resolveThemeNominalRadius(theme(), PILL),
                              backgroundColor: theme().surfaces.modal.states.selected,
                            }}
                          >
                            <Text
                              style={{
                                fontSize: FONT_SIZES.small,
                                fontWeight: FONT_WEIGHTS.medium,
                                color: activeBadgeFg(),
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
                  borderRadius: resolveThemeNominalRadius(theme(), 10),
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.lineSoft,
                  backgroundColor: theme().surfaces.group.background,
                }}
              >
                <Text style={{ ...captionStyle(), color: theme().colors.text }}>
                  {tr('Chat drawer')}
                </Text>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <If
                    when={hasChatSpace(normalizedLayout())}
                    else={
                      <If when={!props.guest}>
                        <Button
                          size="sm"
                          label={tr('Add chat')}
                          emphasis="default"
                          disabled={busy()}
                          onPress={() =>
                            void applyLayout(toggleCompanionChatInLayout(normalizedLayout(), true))
                          }
                        />
                      </If>
                    }
                  >
                    <Button
                      size="sm"
                      label={props.chatDrawerOpen() ? tr('Hide') : tr('Show')}
                      emphasis="default"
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
                      fontSize: FONT_SIZES.small,
                      fontWeight: FONT_WEIGHTS.medium,
                      color: theme().surfaces.modal.foregrounds.secondary,
                    }}
                  >
                    {tr('Installed room plugins')}
                  </Text>
                  <Button
                    size="sm"
                    label={tr('Browse community')}
                    emphasis="quiet"
                    onPress={() => tab.set('discover')}
                  />
                </View>

                <If
                  when={unmountedInstalled().length > 0}
                  else={
                    <Text style={{ ...captionStyle(), color: theme().colors.secondary }}>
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
                          borderRadius: resolveThemeNominalRadius(theme(), 10),
                          borderWidth: theme().geometry.lineWidth,
                          borderColor: theme().colors.lineSoft,
                          backgroundColor: theme().surfaces.group.background,
                        }}
                      >
                        <Icon name="mosaic" size={15} color={theme().colors.secondary} />
                        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                          <Text
                            style={{
                              ...bodyStyle(),
                              color: theme().colors.text,
                              fontWeight: FONT_WEIGHTS.medium,
                            }}
                          >
                            {opt().displayName}
                          </Text>
                          <If when={opt().description}>
                            <Text style={{ ...captionStyle(), color: theme().colors.secondary }}>
                              {opt().description}
                            </Text>
                          </If>
                        </View>
                        <Button
                          size="sm"
                          label={tr('Add to room')}
                          emphasis="primary"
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
              <Text style={{ ...captionStyle(), color: modalDanger() }}>{error()}</Text>
            </If>
          </View>
        </Scroll>
      </If>

      <If when={tab() === 'discover'}>
        <View style={{ gap: 10 }}>
          <SettingsSearch
            label={tr('Search room plugins')}
            value={search()}
            change={(value) => search.set(value)}
          />
          <If when={discoverError()}>
            <Text style={{ ...captionStyle(), color: modalDanger() }}>{discoverError()}</Text>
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
                    animationDuration: theme().motion.pulse,
                    animationTimingFunction: 'ease-in-out',
                    animationIterationCount: 'infinite',
                    animationFrameRate: 30,
                  }}
                >
                  <View
                    style={{
                      height: 48,
                      borderRadius: resolveThemeNominalRadius(theme(), 10),
                      backgroundColor: theme().surfaces.group.background,
                    }}
                  />
                  <View
                    style={{
                      height: 48,
                      borderRadius: resolveThemeNominalRadius(theme(), 10),
                      backgroundColor: theme().surfaces.group.background,
                    }}
                  />
                </View>
              }
            >
              <View style={{ gap: 8 }}>
                <If
                  when={discoverRows().length > 0}
                  else={
                    <Text
                      style={{
                        ...captionStyle(),
                        color: theme().colors.secondary,
                        paddingVertical: 12,
                      }}
                    >
                      {tr('No room plugins found.')}
                    </Text>
                  }
                >
                  <Each of={discoverRows()} key={(repo) => repo.name}>
                    {(repo) => {
                      const installed = computed(() =>
                        props.installed().find((item) => item.packageId === repo().id),
                      );
                      const action = computed(() => communityRoomAction(repo(), installed()));
                      const version = () =>
                        action() === 'update'
                          ? formatVersionTransition(installed()?.version, repo().version)
                          : formatVersionLabel(installed()?.version ?? repo().version);
                      const isInstalling = () => installingRepo() === repo().name;
                      const label = () => {
                        if (action() === 'installed') return tr('Installed');
                        if (action() === 'update')
                          return isInstalling() ? tr('Updating…') : tr('Update');
                        return isInstalling() ? tr('Installing…') : tr('Install');
                      };
                      return (
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 10,
                            paddingHorizontal: 12,
                            paddingVertical: 10,
                            borderRadius: resolveThemeNominalRadius(theme(), 10),
                            borderWidth: theme().geometry.lineWidth,
                            borderColor: theme().colors.lineSoft,
                            backgroundColor: theme().surfaces.group.background,
                          }}
                        >
                          <Icon name="mosaic" size={16} color={theme().colors.accentText} />
                          <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
                            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                              <Text
                                style={{
                                  ...bodyStyle(),
                                  color: theme().colors.text,
                                  fontWeight: FONT_WEIGHTS.medium,
                                }}
                              >
                                {repo().title || repo().name}
                              </Text>
                              <If when={version()}>
                                <Text
                                  style={{ ...captionStyle(), color: theme().colors.secondary }}
                                >
                                  {version()!}
                                </Text>
                              </If>
                            </View>
                            <If when={repo().description}>
                              <Text style={{ ...captionStyle(), color: theme().colors.secondary }}>
                                {repo().description}
                              </Text>
                            </If>
                          </View>
                          <Button
                            size="sm"
                            label={label()}
                            emphasis={action() === 'installed' ? 'default' : 'primary'}
                            loading={isInstalling()}
                            disabled={
                              !repo().installable ||
                              installingRepo() !== null ||
                              action() === 'installed'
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
        <Button size="sm" label={tr('Done')} emphasis="primary" onPress={props.onClose} />
      </DialogFooter>
    </ModalDialog>
  );
}
