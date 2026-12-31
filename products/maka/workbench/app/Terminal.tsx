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

import { TerminalView, type TerminalLinkInput, type TerminalViewRef } from 'maka/host';
import {
  Clipboard,
  cleanup,
  computed,
  effect,
  inputAction,
  keymap,
  openUrl,
  platform,
  Scroll,
  signal,
  Text,
  View,
} from 'nsh';
import { Menu, type MenuItem as NativeMenuItem } from 'nsh/desktop';
import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import { appUpdater } from './appUpdater';
import { InlineCallout } from './Feedback';
import { Icon } from './Icon';
import { tr } from './locale';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsButton } from './SettingsPage';
import { TerminalFindBar } from './TerminalFindBar';
import { mouseAction } from './terminalInput';
import {
  escapeShellPath,
  fileUriToLocalPath,
  sanitizeTerminalPaste,
  shortDirName,
  terminalShortcut,
  usePowerShellQuoting,
  type NavDirection,
  type SplitDirection,
} from './terminalLayout';
import { terminalStatus, type TerminalModel } from './terminalState';
import {
  Button,
  floatingSurfaceStyle,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  PILL,
  resolveButtonRecipe,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveStatusDotColor,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';

function terminalPalette(compact: boolean) {
  const t = useResolvedTheme();
  const c = t.colors;
  const dark = t.dark;
  const surface = compact ? t.surfaces.panel : t.surfaces.group;
  return {
    foreground: surface.foregrounds.text,
    background: surface.background,
    ansi: [
      dark ? c.pressed : surface.foregrounds.text,
      c.danger,
      dark ? '#a3d7a5' : '#126333',
      c.warning,
      surface.foregrounds.accentText,
      dark ? '#cf9ee8' : '#803599',
      dark ? '#8dd7d2' : '#076865',
      dark ? surface.foregrounds.secondary : c.pressed,
      surface.foregrounds.muted,
      ...(dark
        ? ['#ff9999', '#b3e5b0', '#f2cf86', '#9cbdff', '#dfb6f4', '#a6e8e3']
        : ['#a82031', '#087342', '#885400', '#125fc0', '#9b3280', '#006e79']),
      dark ? surface.foregrounds.text : c.surface,
    ],
  };
}

export type TerminalPaneActions = {
  fontSize(): number;
  optionAsAlt(): boolean;
  zoomIn(): void;
  zoomOut(): void;
  resetZoom(): void;
  split(direction: SplitDirection): void;
  newTab(): void;
  closePane(): void;
  restartPane?(): void;
  toggleZoom?(): void;
  isMultiPane?(): boolean;
  isZoomed?(): boolean;
  moveFocus?(dir: NavDirection): void;
  onFocusPane?(): void;
  humanOnly?(): boolean;
  canAskAgent?(): boolean;
  openFile?(target: string, cwd: string, line?: number, column?: number): void;
  askAgent?(quote: QuoteRef): void;
};

export function Terminal(props: {
  model: TerminalModel;
  back(): void;
  active?: () => boolean;
  compact?: boolean;
  dimmed?: () => boolean;
  actions?: TerminalPaneActions;
}) {
  const model = props.model;
  const confirmation = signal(false);
  const focused = signal(false);
  const fileDrag = signal(false);
  const findOpen = signal(false);
  const findFocusSeq = signal(0);
  const findQuery = signal('');
  const findCount = signal(0);
  const findCurrent = signal(0);
  const scrollOffset = signal(0);
  const scrollHasNew = signal(false);

  const palette = computed(() => terminalPalette(!!props.compact));
  const result = () => model.entry().result;
  const powershellQuoting = () => usePowerShellQuoting(platform.os === 'windows', result().cmd);
  const ready = model.controllable;
  const isActive = () => (props.active ? props.active() : true);
  const message = () =>
    appUpdater.isInstalling()
      ? ''
      : model.error() ||
        (model.state() === 'unavailable' ? tr('Waiting for retained output…') : '');
  const output = () => {
    const value = result().output;
    if (!value) return '';
    return value.mode === 'pipes' ? value.stdout + value.stderr : value.scrollback + value.screen;
  };

  let view: TerminalViewRef | undefined;

  const focus = () => {
    if (!view || !isActive() || !model.focusRequested() || !ready()) return;
    model.focusRequested.set(false);
    view.focus();
  };
  effect(focus);

  // Always close FindBar and blur when hidden across Stage tabs so background keep-alive tabs
  // never leak FindBar or terminal shortcuts into the Composer or other Stage tabs.
  effect(() => {
    if (!isActive()) {
      if (findOpen()) {
        findOpen.set(false);
        findQuery.set('');
        findCount.set(0);
        findCurrent.set(0);
      }
      if (focused()) {
        view?.blur();
      }
    }
  });

  const smartPaste = async () => {
    if (!ready()) return;
    try {
      const files = await Clipboard.readFiles();
      if (files.length > 0) {
        const isWin = platform.os === 'windows';
        const powershell = powershellQuoting();
        const escaped = files
          .map((uri) => escapeShellPath(fileUriToLocalPath(uri, isWin), powershell))
          .filter(Boolean)
          .join(' ');
        if (escaped) {
          const cleaned = sanitizeTerminalPaste(`${escaped} `);
          if (cleaned) {
            view?.clearSelection();
            model.action({ type: 'paste', text: cleaned });
          }
          return;
        }
      }
    } catch {
      // Clipboard files may be unavailable on some platforms; continue to text.
    }
    try {
      const text = await Clipboard.readText();
      if (text) {
        const cleaned = sanitizeTerminalPaste(text);
        if (cleaned) {
          view?.clearSelection();
          model.action({ type: 'paste', text: cleaned });
        }
        return;
      }
    } catch {
      // Fall through to image paste trigger.
    }
    view?.clearSelection();
    model.data(platform.os === 'windows' ? '\x1bv' : '\x16');
  };

  const copySelection = async (clearAfterCopy = false) => {
    const selected = (await view?.selectedText()) ?? '';
    if (!selected) return false;
    await writeClipboardText(selected).catch(reportClipboardError);
    if (clearAfterCopy) view?.clearSelection();
    return true;
  };

  const clearTerminal = () => {
    view?.clearScreen();
    if (ready()) model.data('\x0c');
  };

  const openFind = () => {
    findOpen.set(true);
    findFocusSeq.set(findFocusSeq() + 1);
  };

  const closeFind = (refocusTerminal: boolean) => {
    findOpen.set(false);
    findQuery.set('');
    findCount.set(0);
    findCurrent.set(0);
    if (refocusTerminal && isActive()) {
      setTimeout(() => {
        if (isActive()) view?.focus();
      }, 0);
    }
  };

  const requestClosePane = () => {
    props.actions?.closePane();
  };

  const isHumanOnly = () => Boolean(props.actions?.humanOnly?.());
  const canOpenFile = () => Boolean(props.actions?.openFile) && !isHumanOnly();
  const canAskAgent = () =>
    Boolean(props.actions?.askAgent) && !isHumanOnly() && (props.actions?.canAskAgent?.() ?? true);

  const askAgentWithSelection = (selectedText: string) => {
    if (!canAskAgent() || !selectedText.trim()) return;
    const cwd = model.liveCwd();
    const dir = shortDirName(cwd);
    const label = dir ? `${tr('Terminal')} (${dir})` : tr('Terminal');
    const body = cwd ? `cwd: ${cwd}\n\n${selectedText}` : selectedText;
    props.actions?.askAgent?.({ label, text: body });
  };

  const handleOpenLink = (event: TerminalLinkInput) => {
    if (event.kind === 'url') {
      void openUrl(event.target).catch(() => undefined);
      return;
    }
    if (!canOpenFile()) return;
    props.actions?.openFile?.(
      event.target,
      model.liveCwd(),
      event.line ?? undefined,
      event.column ?? undefined,
    );
  };

  const handleContextMenu = (event: {
    x: number;
    y: number;
    hasSelection: boolean;
    selectedText: string;
  }) => {
    if (platform.os === 'web' || platform.idiom === 'terminal') return;
    const items: NativeMenuItem[] = [];
    const actions = props.actions;

    if (event.hasSelection && event.selectedText) {
      items.push({
        label: tr('Copy'),
        onSelect: () => {
          void writeClipboardText(event.selectedText).catch(reportClipboardError);
        },
      });
      if (canAskAgent()) {
        items.push({
          label: tr('Ask Agent'),
          onSelect: () => askAgentWithSelection(event.selectedText),
        });
      }
      items.push({ type: 'separator' });
      items.push({
        label: tr('Clear'),
        onSelect: clearTerminal,
      });
      if (actions && !model.agentOwned()) {
        items.push({ type: 'separator' });
        items.push({
          label: tr('Split Right'),
          onSelect: () => actions.split('row'),
        });
        items.push({
          label: tr('Split Down'),
          onSelect: () => actions.split('col'),
        });
        items.push({
          label: tr('Close'),
          onSelect: requestClosePane,
        });
      }
    } else {
      if (ready()) {
        items.push({
          label: tr('Paste'),
          onSelect: () => void smartPaste(),
        });
      }
      items.push({
        label: tr('Select All'),
        onSelect: () => view?.selectAll(),
      });
      items.push({
        label: tr('Clear'),
        onSelect: clearTerminal,
      });
      if (actions && !model.agentOwned()) {
        items.push({ type: 'separator' });
        items.push({
          label: tr('Split Right'),
          onSelect: () => actions.split('row'),
        });
        items.push({
          label: tr('Split Down'),
          onSelect: () => actions.split('col'),
        });
        if (actions.isMultiPane?.() && actions.toggleZoom) {
          items.push({
            label: actions.isZoomed?.() ? tr('Restore Pane') : tr('Zoom Pane'),
            onSelect: () => actions.toggleZoom?.(),
          });
        }
        items.push({ type: 'separator' });
        items.push({
          label: tr('Close'),
          onSelect: requestClosePane,
        });
      }
    }
    if (items.length > 0) {
      void Menu.popup(items, { x: event.x, y: event.y });
    }
  };

  // Terminal-scoped keybindings while focused.
  effect(() => {
    if (!focused() || !isActive()) return;
    const actions = props.actions;
    const isMac = platform.os === 'macos';
    const bindings: Record<string, () => void> = {
      'ctrl+shift+space': () => view?.blur(),
      [terminalShortcut('find', isMac)]: () => {
        openFind();
      },
      [terminalShortcut('clear', isMac)]: () => clearTerminal(),
      [terminalShortcut('selectAll', isMac)]: () => view?.selectAll(),
      'mod+c': () => {
        void copySelection(!isMac).then((copied) => {
          if (!copied && !isMac && ready()) {
            model.data('\x03');
          }
        });
      },
      'mod+v': () => {
        void smartPaste();
      },
      [terminalShortcut('prevPrompt', isMac)]: () => {
        view?.scrollToPrompt(true);
      },
      [terminalShortcut('nextPrompt', isMac)]: () => {
        view?.scrollToPrompt(false);
      },
    };
    if (!isMac) {
      bindings[terminalShortcut('copy', false)] = () => {
        void copySelection(true);
      };
      bindings[terminalShortcut('paste', false)] = () => {
        void smartPaste();
      };
    }

    if (actions) {
      bindings['mod+='] = () => actions.zoomIn();
      bindings['mod+plus'] = () => actions.zoomIn();
      bindings['mod+-'] = () => actions.zoomOut();
      bindings['mod+0'] = () => actions.resetZoom();
      if (!model.agentOwned()) {
        bindings[terminalShortcut('splitRight', isMac)] = () => actions.split('row');
        bindings[terminalShortcut('splitDown', isMac)] = () => actions.split('col');
        bindings[terminalShortcut('newTab', isMac)] = () => actions.newTab();
        bindings[terminalShortcut('closePane', isMac)] = () => requestClosePane();
        if (actions.toggleZoom) {
          bindings[terminalShortcut('toggleZoom', isMac)] = () => actions.toggleZoom?.();
        }
        if (actions.moveFocus) {
          bindings['alt+mod+left'] = () => actions.moveFocus?.('left');
          bindings['alt+mod+right'] = () => actions.moveFocus?.('right');
          bindings['alt+mod+up'] = () => actions.moveFocus?.('up');
          bindings['alt+mod+down'] = () => actions.moveFocus?.('down');
        }
      }
    }

    return keymap.bind(bindings, { when: 'always', overFocused: true });
  });

  cleanup(() => {
    view = undefined;
    model.present();
    model.release();
  });

  const nonZeroExit = () =>
    !model.running() &&
    !model.agentOwned() &&
    (result().exitCode !== 0 || result().status !== 'completed');

  return (
    <View
      testID="terminal-body"
      style={{
        flex: 1,
        minHeight: 0,
        gap: 4,
        opacity: props.dimmed?.() ? 0.85 : 1,
      }}
    >
      <If when={model.agentOwned()}>
        <View style={{ flexDirection: 'row', alignItems: 'center', flexShrink: 0, gap: 6 }}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Back to Agent commands')}
            tooltip={<Tooltip content={tr('Back to Agent commands')} />}
            onPress={props.back}
            style={resolveControlStyle(useResolvedTheme(), {
              touch: platform.idiom === 'phone' || platform.idiom === 'pad',
            })}
            focusStyle={resolveFocusRingStyle(useResolvedTheme())}
          >
            <Icon
              name="back"
              size={14}
              color={resolveButtonRecipe(useResolvedTheme(), { emphasis: 'quiet' }).iconColor}
            />
          </Button>
          <Text
            tooltip={<Tooltip content={result().cmd} />}
            style={[
              {
                fontSize: FONT_SIZES.secondary,
                lineHeight: useResolvedTheme().terminal ? 16 : 20,
                flex: 1,
                minWidth: 0,
                color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
              },
              { numberOfLines: 1 },
            ]}
          >
            {result().cmd}
          </Text>
          <If when={model.canStop()}>
            <SettingsButton
              label={tr('Stop command…')}
              accessibilityLabel={tr('Stop command…')}
              tone="quiet"
              disabled={model.stopping()}
              onPress={() => confirmation.set(true)}
            />
          </If>
        </View>
      </If>

      <View
        testID="terminal-surface"
        style={{
          flex: 1,
          minHeight: 0,
          position: 'relative',
          ...(!props.compact && {
            borderRadius: useResolvedTheme().terminal ? 0 : lookRadius(useResolvedTheme().look, 10),
            borderWidth: 1,
            borderColor: focused()
              ? useResolvedTheme().colors.line
              : useResolvedTheme().colors.lineSoft,
            backgroundColor: useResolvedTheme().surfaces.group.background,
          }),
          overflow: 'hidden',
        }}
      >
        <If
          when={Boolean(model.grid)}
          else={
            <Scroll style={{ flex: 1, minHeight: 0, paddingHorizontal: 10, paddingVertical: 6 }}>
              <View selectable>
                <Text
                  style={{
                    fontFamily: 'monospace',
                    fontSize: FONT_SIZES.secondary,
                    lineHeight: useResolvedTheme().terminal ? 16 : 20,
                    color: (props.compact
                      ? useResolvedTheme().surfaces.panel
                      : useResolvedTheme().surfaces.group
                    ).foregrounds.text,
                    userSelect: 'text',
                  }}
                >
                  {output()}
                </Text>
              </View>
            </Scroll>
          }
        >
          <TerminalView
            grid={model.grid!}
            ref={(node) => {
              view = node;
              model.present(() => node.refresh());
              focus();
            }}
            accessibilityLabel={tr('Terminal')}
            palette={palette()}
            accent={useResolvedTheme().colors.accent}
            fontSize={props.actions ? props.actions.fontSize() : 13}
            lineHeight={1.38}
            paddingX={10}
            paddingY={6}
            optionAsAlt={props.actions ? props.actions.optionAsAlt() : platform.os === 'macos'}
            searchQuery={findOpen() ? findQuery() : ''}
            findActive={findOpen() && findQuery().length > 0}
            readOnly={!ready()}
            powershellQuoting={powershellQuoting()}
            onData={({ data }) => model.data(data)}
            onPaste={({ text }) => model.action({ type: 'paste', text })}
            onMouse={(mouse) => model.action(mouseAction(mouse))}
            onResize={model.resize}
            onOpenLink={(event) => handleOpenLink(event)}
            onContextMenu={(event) => handleContextMenu(event)}
            onScrollChange={(event) => {
              scrollOffset.set(event.offset);
              scrollHasNew.set(event.hasNewOutput);
            }}
            onSearchChange={(event) => {
              findCount.set(event.count);
              findCurrent.set(event.current);
            }}
            onFileDrag={({ active }) => fileDrag.set(active)}
            onFocus={() => {
              if (!isActive()) {
                view?.blur();
                return;
              }
              focused.set(true);
              props.actions?.onFocusPane?.();
              model.takeControl();
            }}
            onBlur={() => {
              focused.set(false);
              model.release();
            }}
            style={{ flex: 1, minHeight: 0 }}
          />
        </If>

        {/* Zero-jitter file-drop focus ring overlay */}
        <If when={fileDrag()}>
          <View
            style={[
              {
                position: 'absolute',
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                borderRadius: useResolvedTheme().terminal
                  ? 0
                  : lookRadius(useResolvedTheme().look, 9),
                borderWidth: 2,
                borderColor: useResolvedTheme().states.focusRing,
              },
              { pointerEvents: 'none' },
            ]}
          />
        </If>

        {/* Floating Find Bar (Cmd+F) */}
        <If when={findOpen()}>
          <TerminalFindBar
            active={isActive}
            paneFocused={focused}
            focusSeq={findFocusSeq}
            query={findQuery}
            count={findCount}
            current={findCurrent}
            onChange={(value) => findQuery.set(value)}
            onStep={(backwards) => view?.findNext(backwards)}
            onClose={closeFind}
          />
        </If>

        {/* Minimal Scroll-to-Bottom Pill when scrolled up into history */}
        <If when={scrollOffset() > 0}>
          <Button
            emphasis="quiet"
            testID="terminal-scroll-bottom"
            accessibilityLabel={tr('Scroll to bottom')}
            tooltip={<Tooltip content={tr('Scroll to bottom')} placement="top" />}
            onPress={() => {
              view?.scrollToBottom();
              view?.focus();
            }}
            style={{
              ...floatingSurfaceStyle(useResolvedTheme()),
              position: 'absolute',
              right: 12,
              bottom: 12,
              height: 28,
              minHeight: 28,
              paddingHorizontal: 10,
              paddingVertical: 0,
              borderRadius: useResolvedTheme().terminal
                ? 0
                : lookRadius(useResolvedTheme().look, PILL),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
            focusStyle={resolveFocusRingStyle(useResolvedTheme())}
          >
            <Icon
              name="latest"
              size={14}
              color={useResolvedTheme().surfaces.floating.foregrounds.text}
            />
            <If when={scrollHasNew()}>
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: useResolvedTheme().colors.accent,
                }}
              />
            </If>
          </Button>
        </If>

        {/* Clean exit footer for non-zero exit personal shells */}
        <If when={nonZeroExit()}>
          <View
            testID="terminal-exit-bar"
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              paddingHorizontal: 10,
              paddingVertical: 6,
              borderTopWidth: 1,
              borderTopColor: useResolvedTheme().colors.lineSoft,
              backgroundColor: useResolvedTheme().surfaces.panel.background,
              gap: 8,
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: resolveStatusDotColor(useResolvedTheme(), 'danger', 'panel'),
                }}
              />
              <Text
                style={{
                  fontSize: FONT_SIZES.secondary,
                  lineHeight: useResolvedTheme().terminal ? 16 : 20,
                  color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
                  fontWeight: FONT_WEIGHTS.medium,
                }}
              >
                {result().exitCode != null
                  ? tr('Exit {code}', { code: String(result().exitCode!) })
                  : terminalStatus(result().status)}
              </Text>
            </View>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <If when={Boolean(props.actions?.restartPane)}>
                <Button
                  emphasis="quiet"
                  accessibilityLabel={tr('Restart')}
                  onPress={() => props.actions?.restartPane?.()}
                  style={{
                    height: 24,
                    minHeight: 24,
                    paddingHorizontal: 10,
                    paddingVertical: 0,
                    borderRadius: PILL,
                    alignItems: 'center',
                    justifyContent: 'center',
                    borderWidth: 1,
                    borderColor: useResolvedTheme().colors.lineSoft,
                    backgroundColor: useResolvedTheme().surfaces.group.background,
                  }}
                  focusStyle={resolveFocusRingStyle(useResolvedTheme())}
                >
                  <Text
                    style={{
                      fontSize: FONT_SIZES.secondary,
                      lineHeight: useResolvedTheme().terminal ? 16 : 20,
                      color: useResolvedTheme().surfaces.group.foregrounds.text,
                      fontWeight: FONT_WEIGHTS.medium,
                    }}
                  >
                    {tr('Restart')}
                  </Text>
                </Button>
              </If>
              <If when={Boolean(props.actions)}>
                <Button
                  emphasis="quiet"
                  accessibilityLabel={tr('Close')}
                  onPress={() => props.actions?.closePane()}
                  style={{
                    height: 24,
                    minHeight: 24,
                    paddingHorizontal: 10,
                    paddingVertical: 0,
                    borderRadius: PILL,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  focusStyle={resolveFocusRingStyle(useResolvedTheme())}
                >
                  <Text
                    style={{
                      fontSize: FONT_SIZES.secondary,
                      lineHeight: useResolvedTheme().terminal ? 16 : 20,
                      color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                    }}
                  >
                    {tr('Close')}
                  </Text>
                </Button>
              </If>
            </View>
          </View>
        </If>
      </View>

      <If when={model.agentOwned() && !model.running()}>
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: useResolvedTheme().terminal ? 16 : 20,
            flexShrink: 0,
            color: useResolvedTheme().surfaces.panel.foregrounds.muted,
          }}
        >
          {terminalStatus(result().status)}
          {result().exitCode != null
            ? ` · ${tr('Exit {code}', { code: String(result().exitCode!) })}`
            : ''}
        </Text>
      </If>

      <If when={Boolean(message())}>
        <InlineCallout
          message={message()}
          tone={model.error() ? 'danger' : 'info'}
          action={
            model.error() && model.canRetry()
              ? { label: tr('Retry'), onPress: inputAction(model.retry, null) }
              : undefined
          }
        />
      </If>

      <ModalDialog
        open={isActive() && confirmation() && model.canStop()}
        size="alert"
        onCancel={() => confirmation.set(false)}
      >
        <DialogHeader
          title={tr('Stop this agent command?')}
          detail={`${result().cmd}\n${tr('The agent sees it as stopped and may start it again.')}`}
        />
        <DialogFooter>
          <SettingsButton
            label={tr('Cancel')}
            tone="quiet"
            autoFocus
            onPress={() => confirmation.set(false)}
          />
          <SettingsButton
            label={tr('Stop process')}
            accessibilityLabel={tr('Confirm stop terminal process')}
            tone="danger"
            onPress={() => {
              confirmation.set(false);
              void model.stop();
            }}
          />
        </DialogFooter>
      </ModalDialog>
    </View>
  );
}
