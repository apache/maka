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
  COMPOSER_CORNER,
  COMPOSER_TRAY_INSET,
  FONT_SIZES,
  FONT_WEIGHTS,
  MenuItem,
  PILL,
  Tooltip,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  layeredColor,
  resolveComposerFieldStyle,
  resolveComposerIconSlotStyle,
  resolveComposerToolbarControlStyle,
  resolveComposerToolbarMetrics,
  resolveComposerTrayStyle,
  resolveControlShadowStyle,
  resolveControlStyle,
  resolveDisplayTextStyle,
  resolveMenuDetailTextStyle,
  resolveMenuRowStyle,
  resolveOnSolidColor,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { hasOpenModalSurface } from '../../../../products/maka/workbench/app/ModalDialog';
import { insertPromptTemplateEdit } from '../../../../products/maka/workbench/app/promptTemplatesCore';
import {
  promptHistoryDirections,
  stepPromptHistory,
  touchPromptHistoryCursor,
  type PromptHistoryCursor,
  type PromptHistorySelection,
} from '../../../../products/maka/workbench/app/promptHistory';
import { ProjectMcp } from '../../../../products/maka/workbench/app/ProjectMcpConsent';
import { sendBlockNotice } from './sendBlockNotice';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { cleanup, effect, Image, inputAction, signal, Text, untracked, View } from 'nsh';
import { ContextMenu, Input } from 'nsh/base';
import type { JSX, ViewRef } from 'nsh';
import { platform, windowSize } from 'nsh';
import { keymap } from 'nsh';
import { currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import {
  DraftAttachments,
  StagedAttachments,
} from '../../../../products/maka/workbench/app/Attachments';
import { ComposerDetails } from '../../../../products/maka/workbench/app/ComposerDetails';
import { ComposerShelf, ComposerShelfRow } from '../../../../products/maka/workbench/app/Feedback';
import { toast } from '../../../../products/maka/workbench/app/toastStore';
import { SessionPermissionsSelect } from '../../../../products/maka/workbench/app/SessionPermissionsSelect';
import type { AgentExecution } from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import { hasComposerContent } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type {
  ComposerBackend,
  ComposerDropBounds,
  ComposerReferenceInsertResult,
  ComposerSession,
  ComposerShelfStatus,
  ComposerViewInput,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const compactWindow = () => windowSize().height < 480;
const COMPOSER_COLUMN_STYLE = {
  width: '100%' as const,
  maxWidth: 800,
  alignSelf: 'center' as const,
  paddingHorizontal: 16,
};
const bodyStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.body,
  lineHeight: t.terminal ? 16 : 20,
});
const captionStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: t.terminal ? 16 : 20,
});
const inputStyleOf = (t: ResolvedTheme) => ({
  fontSize: isTouchIdiom() ? 16 : FONT_SIZES.body,
  lineHeight: t.terminal ? 16 : isTouchIdiom() ? 22 : 20,
});
const renderTip = (get: () => string | undefined) => {
  const v = get();
  return v ? <Tooltip content={v} /> : undefined;
};
const iconSlotOf = (t: ResolvedTheme) => {
  const s = resolveComposerIconSlotStyle(t, { touch: isTouchIdiom() });
  return { ...s, minHeight: s.height, paddingHorizontal: 0, paddingVertical: 0 };
};
import { delayed } from '../../../../products/maka/workbench/app/delayed';
import {
  LOADING_DELAY_MS,
  createRiseMotion,
  LoadingIndicator,
} from '../../../../products/maka/workbench/app/Loading';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { STREAM_TOKENS } from '../../../../products/maka/workbench/app/streamPacing';
import { ContextGauge } from '../../../../products/maka/workbench/app/ContextGauge';
import {
  composerToolbar,
  NARROW_COMPOSER_TOOLBAR_WIDTH,
  ToolbarCompactProvider,
  type ComposerToolbarSlot,
} from '../../../../products/maka/workbench/app/composerToolbar';
import { FileDropHint } from '../../../../products/maka/workbench/app/FileDropHint';
import { DraftQuotes } from './DraftQuotes';
import { ComposerCompletion, createComposerCompletion } from './ComposerCompletion';
import { referenceEdit, validSelection, type Selection } from './composerCompletionSyntax';
import {
  dictationPreferences,
  supportsDictation,
} from '../../../../products/maka/workbench/app/dictationPreferences';
import {
  attachDictation,
  DictationBar,
  DictationLivePreview,
  dictationRetryStatus,
  microphonePermissionKey,
} from '../../../../products/maka/workbench/app/InlineDictation';
import {
  createText,
  errorMessage,
  message,
  UiError,
} from '../../../../products/maka/workbench/app/text';
import { createComposerPaste } from '../../../../products/maka/workbench/app/composerPaste';
import { RichInput } from '../../../../products/maka/workbench/app/RichInput';
import type { ComposerEditor } from '../../../../products/maka/workbench/app/ComposerEditor';
import { HeroMark } from '../../../../products/maka/workbench/app/QuickBar';
import logo from '../../../../products/maka/workbench/app/assets/maka.png';

let nextComposerToastOwner = 1;

export function Composer(props: ComposerViewInput<JSX.Element> & { rootId?: string }) {
  const theme = () => useResolvedTheme();
  const completion = createComposerCompletion({
    rootId: props.rootId,
    session: props.session,
    pending: () => props.pending?.() ?? null,
    commands: props.commands,
    active: props.active,
  });
  let composerCardRef: ViewRef | null = null;
  const measureComposerCard = async (): Promise<ComposerDropBounds | null> => {
    const box = await composerCardRef?.measure();
    if (!box) return null;
    return {
      x: box.pagePosition.x,
      y: box.pagePosition.y,
      width: box.bounds.size.width,
      height: box.bounds.size.height,
    };
  };
  props.measureComposerCard?.(measureComposerCard);
  cleanup(() => {
    composerCardRef = null;
    props.measureComposerCard?.(null);
  });
  const dictation = signal<ReturnType<typeof attachDictation> | null>(null);
  const dictationError = createText();
  if (desktopAvailable && supportsDictation()) {
    void dictationPreferences.initialize();
    cleanup(
      currentWindow().on('focusChange', ({ focused }) => {
        const target = dictation();
        if (focused && dictationPreferences.enabled() && target?.permission())
          target.refreshPermission();
      }),
    );
  }
  effect(() => {
    const target = dictation();
    if (!dictationPreferences.enabled()) {
      dictationError.set('');
      if (target && (target.phase() !== 'idle' || target.permission() !== null)) target.cancel();
    }
  });
  effect(() => {
    const phase = dictation()?.phase();
    if (phase && phase !== 'idle') dictationError.set('');
  });
  const listening = () => !!dictation() && dictation()!.listening();
  const predictionEditor = signal<{
    owner: ComposerSession | null;
    targetId: string;
    node: ComposerEditor;
  } | null>(null);
  const editorSelection = signal<PromptHistorySelection>({ start: 0, end: 0 });
  const historyCursor = signal<PromptHistoryCursor | null>(null);
  const suggestedMessage = () => {
    if (
      !props.active() ||
      props.blocked?.() ||
      completion.composing() ||
      completion.opened() !== null
    )
      return null;
    const owner = props.session();
    if (owner) {
      if (
        !owner.connected() ||
        !owner.editable() ||
        owner.loading() ||
        owner.recovering() ||
        owner.continuing() ||
        owner.run() !== null ||
        owner.draft() !== '' ||
        owner.attachments.restoring() ||
        owner.attachments.files().length > 0 ||
        !!owner.quotes().length ||
        owner.attachments.rows().length > 0
      )
        return null;
      return owner.prediction.current();
    }
    const local = props.pending?.() ?? null;
    if (
      !local?.prediction ||
      (platform.idiom !== 'terminal' && (props.needsConnection?.() ?? false)) ||
      !local.ready() ||
      local.sending() ||
      local.picking() ||
      local.workspace() === '' ||
      local.draft() !== '' ||
      local.files().length > 0
    )
      return null;
    return local.prediction.current();
  };
  const dismissSuggestedMessage = (targetId: string, sourceTurnId: string) => {
    const owner = props.session();
    if (owner && owner.sessionId === targetId) {
      owner.prediction.dismiss(sourceTurnId);
      return;
    }
    const local = props.pending?.() ?? null;
    if (local && local.id === targetId) {
      local.prediction?.dismiss(sourceTurnId);
    }
  };
  const acceptSuggestedMessage = (offered: {
    targetId: string;
    sourceTurnId: string;
    text: string;
  }) => {
    const owner = props.session();
    const local = owner ? null : (props.pending?.() ?? null);
    const activeTargetId = owner?.sessionId ?? local?.id ?? null;
    const suggestion = suggestedMessage();
    const editor = predictionEditor();
    if (
      completion.composing() ||
      activeTargetId === null ||
      activeTargetId !== offered.targetId ||
      editor?.targetId !== offered.targetId ||
      suggestion?.sourceTurnId !== offered.sourceTurnId ||
      suggestion.text !== offered.text
    )
      return;
    editor.node.focus();
    editor.node.replaceRange({
      start: 0,
      end: 0,
      text: offered.text,
      expectedText: '',
      expectedSelection: { start: 0, end: 0 },
    });
    dismissSuggestedMessage(offered.targetId, offered.sourceTurnId);
  };
  effect(() => {
    const owner = props.session();
    const local = owner ? null : (props.pending?.() ?? null);
    const targetId = owner?.sessionId ?? local?.id ?? null;
    const suggestion = suggestedMessage();
    const editor = predictionEditor();
    if (!targetId || !suggestion || editor?.targetId !== targetId || completion.composing()) return;
    const offered = {
      targetId,
      sourceTurnId: suggestion.sourceTurnId,
      text: suggestion.text,
    };
    const bindings = ['tab', 'right', 'enter'].map((key) =>
      editor.node.bindKey(key, () => acceptSuggestedMessage(offered)),
    );
    return () => bindings.forEach((unbind) => unbind());
  });
  effect(() => {
    props.session()?.sessionId;
    historyCursor.set(null);
  });
  effect(() => {
    const owner = props.session();
    const cursor = historyCursor();
    if (cursor !== null && (!owner || owner.draft() !== cursor.text)) {
      historyCursor.set(null);
    }
  });
  const historyEditor = () => {
    const owner = props.session();
    const current = predictionEditor();
    if (
      !owner ||
      current?.owner !== owner ||
      !props.active() ||
      props.blocked?.() ||
      !owner.editable() ||
      hasOpenModalSurface() ||
      completion.composing() ||
      completion.opened() !== null ||
      listening()
    )
      return;
    return { owner, node: current.node };
  };
  if (platform.os !== 'web')
    effect(() => {
      const current = historyEditor();
      if (current?.owner.promptHistory?.().length)
        return current.node.bindKey('ctrl+r', () => completion.openHistory(current.owner));
    });
  const stepHistory = (direction: -1 | 1) => {
    const owner = historyEditor()?.owner;
    if (!owner) return;
    const entries = owner.promptHistory?.() ?? [];
    const recovered = direction === -1 ? completion.clearedDraft(owner) : null;
    const next =
      recovered === null
        ? stepPromptHistory(entries, historyCursor(), owner.draft(), direction)
        : { text: recovered, cursor: null };
    if (!next) return;
    completion.suppress(owner, next.text);
    owner.changeDraft(next.text);
    historyCursor.set(next.cursor);
  };
  effect(() => {
    const current = historyEditor();
    if (!current) return;
    const owner = current.owner;
    const entries = owner.promptHistory?.() ?? [];
    const dirs =
      completion.clearedDraft(owner) !== null
        ? { up: true, down: false }
        : promptHistoryDirections(entries, historyCursor(), owner.draft(), editorSelection());
    const unbind: (() => void)[] = [];
    if (dirs.up) unbind.push(current.node.bindKey('up', () => stepHistory(-1), { repeat: true }));
    if (dirs.down)
      unbind.push(current.node.bindKey('down', () => stepHistory(1), { repeat: true }));
    return () => unbind.forEach((remove) => remove());
  });
  const hero = () => props.session() === null || props.session()!.empty();
  // Focused composer highlights its ring via `composerFieldStyle`.
  const editorFocused = signal(false);
  const cardRadius = () =>
    platform.idiom === 'terminal' && compactWindow()
      ? 12
      : resolveThemeNominalRadius(theme(), COMPOSER_CORNER);
  // Desktop only: the terminal keeps its start pane as it is.
  const noConnections = () => platform.idiom !== 'terminal' && (props.needsConnection?.() ?? false);
  const pending = () => props.pending?.() ?? null;
  // External CLIs run outside the session sandbox, so its setting would not apply to them.
  const externalAgent = () => {
    const backend = props.session() ? props.session()!.backend() : (pending()?.backend() ?? null);
    return backend?.kind === 'executor' && backend.selection.executor === 'external';
  };
  let pendingDrop: ((event: { uris: string[] }) => void) | null = null;
  props.dropFiles?.((event) => {
    const owner = props.session();
    if (owner) completion.drop(owner, event);
    else pendingDrop?.(event);
  });
  const sendPending = ({
    owner,
    text,
    expected,
  }: {
    owner: string;
    text: string;
    expected: string;
  }) => {
    const current = pending();
    if (current?.id === owner) completion.submitPending(current, text, expected);
  };
  const sendBlock = () => props.session()?.sendBlock() ?? null;
  const blocked = () => sendBlock() !== null;
  const confirming = () =>
    !!props.session()?.loading() ||
    !!props.session()?.recovering() ||
    !!props.session()?.continuing() ||
    !!pending()?.sending();
  const showSessionLoading = delayed(
    () => !!props.session()?.loading() || !!props.session()?.recovering(),
    LOADING_DELAY_MS,
  );
  const showPrimaryLoading = () =>
    stopPrimary()
      ? props.session()!.stopping()
      : !!props.session()?.continuing() || !!pending()?.sending() || showSessionLoading();
  // Only draft blocks belong to the composer's own status row; workspace, transcript,
  // and attachment-tray blocks are rendered by their owning surfaces.
  const draftNotice = sendBlockNotice(sendBlock, ['draft']);
  const warning = () => (confirming() ? '' : draftNotice());
  const cannotSend = () =>
    props.blocked?.() ||
    (props.session() === null &&
      (pending() === null ||
        pending()!.sending() ||
        (!completion.isCommand() && !pending()!.ready()) ||
        (!pending()!.draft().trim() && !pending()!.files().length))) ||
    (props.session() !== null && !props.session()!.editable()) ||
    (!completion.isCommand() &&
      (!!blocked() ||
        (!props.session()?.draft().trim() &&
          !props.session()?.attachments.files().length &&
          !props.session()?.quotes().length &&
          !pending()?.draft().trim() &&
          !pending()?.files().length)));
  const hasContent = () => {
    const owner = props.session();
    return (
      completion.composing() ||
      (owner !== null &&
        hasComposerContent(owner.draft().trim(), owner.attachments.files(), owner.quotes()))
    );
  };
  const running = () => props.session()?.connected() === true && props.session()?.run() != null;
  const continuationSource = () => {
    const value = props.session()?.continuation();
    return !props.session()?.run() && !hasContent() && value ? value.source : null;
  };
  const stopPrimary = () => running() && !hasContent();
  const sendDisabled = () => cannotSend() || completion.composing();
  const continueDisabled = () =>
    !!props.blocked?.() ||
    !!props.session()?.continuing() ||
    !!blocked() ||
    !props.session()?.editable() ||
    props.session()?.modelDetails().kind !== 'ready';
  const primaryDisabled = () =>
    stopPrimary()
      ? props.session()!.stopping()
      : continuationSource() !== null
        ? continueDisabled()
        : sendDisabled();
  const continueRendered = ({
    owner,
    source,
    backend,
  }: {
    owner: string;
    source: AgentExecution;
    backend: ComposerBackend;
  }) => {
    const session = props.session();
    if (session?.sessionId === owner && props.active() && !continueDisabled())
      void session.continueRun(source, backend);
  };
  const cardFocused = signal(false);
  const toolbarWidth = signal(0);
  const narrowToolbar = () =>
    platform.idiom !== 'terminal' &&
    toolbarWidth() > 0 &&
    toolbarWidth() < NARROW_COMPOSER_TOOLBAR_WIDTH;
  const toggleAttachments = () => {
    const owner = props.session();
    if (owner && owner.editable())
      owner.attachments.open({ owner: owner.sessionId, value: !owner.attachments.picker() });
    else if (pending()) pending()!.openPicker(!pending()!.picking());
  };
  // A file drag over the editor leaves the conversation's own drop target.
  const draggingOverEditor = signal(false);
  const fileDragging = () =>
    platform.idiom !== 'terminal' &&
    (props.session() !== null || pending() !== null) &&
    (draggingOverEditor() || (props.fileDragging?.() ?? false));
  const controlCClearsDraft = () => platform.idiom === 'terminal';
  effect(() => {
    const owner = props.session();
    if (
      controlCClearsDraft() &&
      cardFocused() &&
      props.active() &&
      !hasOpenModalSurface() &&
      owner?.editable() &&
      owner.run() === null &&
      owner.draft()
    )
      return keymap.bind('ctrl+c', completion.clearDraft, { when: 'notEditing' });
  });
  effect(() => {
    const owner = props.session();
    const current = predictionEditor();
    if (
      controlCClearsDraft() &&
      owner &&
      current?.owner === owner &&
      props.active() &&
      owner.editable() &&
      owner.run() === null &&
      owner.draft()
    )
      return current.node.bindKey('ctrl+c', completion.clearDraft, { fallback: true });
  });
  const escapeComposer = () => {
    if (listening()) {
      dictation()?.cancel();
      return;
    }
    if (completion.composing()) return;
    const owner = props.session();
    if (owner && owner.editable()) {
      const replyIndex = owner.quotes().findIndex((quote) => Boolean(quote.isReply));
      if (replyIndex >= 0) {
        owner.removeQuote(replyIndex);
        return;
      }
    }
    const suggestion = suggestedMessage();
    const targetId = props.session()?.sessionId ?? props.pending?.()?.id ?? null;
    if (suggestion && targetId !== null) dismissSuggestedMessage(targetId, suggestion.sourceTurnId);
    else props.stopAction()();
  };
  effect(() => {
    if (cardFocused() && props.active() && !hasOpenModalSurface())
      return keymap.bind('escape', escapeComposer, { when: 'notEditing' });
  });
  effect(() => {
    if (cardFocused() && props.active() && !hasOpenModalSurface())
      return keymap.bind('mod+u', () => toggleAttachments(), { when: 'always' });
  });
  const workspaceLabel = () => {
    const path = props.session()?.workspace() ?? pending()?.workspace();
    return path
      ? (path
          .split(path.startsWith('/') ? '/' : /[\\/]/)
          .filter(Boolean)
          .at(-1) ?? path)
      : tr('Choose workspace');
  };
  const workspaceHidden = () => Boolean(props.hideWorkspace?.());
  const workspaceControl = () =>
    props.workspacePicker || (
      <Button
        emphasis="quiet"
        accessibilityLabel={tr('Choose composer workspace')}
        tooltip={renderTip(() => props.session()?.workspace() || tr('Choose workspace'))}
        onPress={props.chooseWorkspace}
        style={
          narrowToolbar()
            ? { ...iconSlotOf(theme()), borderRadius: resolveThemeNominalRadius(theme(), 8) }
            : {
                ...(platform.idiom === 'terminal'
                  ? resolveControlStyle(theme(), { touch: isTouchIdiom() })
                  : resolveComposerToolbarControlStyle(theme(), { touch: isTouchIdiom() })),
                flexDirection: 'row',
                alignItems: 'center',
                maxWidth: '100%',
                minWidth: 0,
                flexShrink: 1,
                gap: platform.idiom === 'terminal' ? 8 : 4,
              }
        }
        hoverStyle={{
          backgroundColor:
            platform.idiom === 'terminal'
              ? theme().surfaces.group.background
              : theme().surfaces.sheet.states.hover,
        }}
        activeStyle={{
          backgroundColor:
            platform.idiom === 'terminal'
              ? theme().colors.pressed
              : theme().surfaces.sheet.states.press,
        }}
      >
        <Icon
          name="folder"
          size={resolveComposerToolbarMetrics(theme(), { touch: isTouchIdiom() }).iconSize}
          color={
            platform.idiom === 'terminal' || !narrowToolbar()
              ? theme().colors.secondary
              : theme().colors.muted
          }
        />
        <If when={!narrowToolbar()}>
          <Text
            style={[
              {
                ...captionStyleOf(theme()),
                color: theme().colors.secondary,
                minWidth: 0,
                flexShrink: 1,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {workspaceLabel()}
          </Text>
          <Icon
            name="down"
            size={resolveComposerToolbarMetrics(theme(), { touch: isTouchIdiom() }).chevronSize}
            color={platform.idiom === 'terminal' ? theme().colors.secondary : theme().colors.muted}
          />
        </If>
      </Button>
    );
  const primaryButton = () => (
    <Button
      emphasis="primary"
      pressScale="icon"
      accessibilityLabel={
        stopPrimary()
          ? props.session()!.stopping()
            ? tr('Stopping…')
            : tr('Stop response')
          : continuationSource() !== null
            ? tr('Continue response')
            : tr('Send message')
      }
      tooltip={renderTip(() =>
        stopPrimary()
          ? `${tr('Stop response')} · Esc`
          : continuationSource() !== null
            ? tr('Continue response')
            : `${tr('Send message')} · Enter`,
      )}
      disabled={primaryDisabled()}
      onPress={
        stopPrimary()
          ? inputAction(props.session()!.stop, props.session()!.run())
          : continuationSource() !== null
            ? inputAction(continueRendered, {
                owner: props.session()!.sessionId,
                source: continuationSource()!,
                backend: props.session()!.backend(),
              })
            : props.session()
              ? inputAction(completion.send, {
                  owner: props.session()!.sessionId,
                  text: props.session()!.draft(),
                  backend: props.session()!.backend(),
                  attachments: props.session()!.attachments.ids(),
                  quotes: props.session()!.quotes(),
                  delivery: 'steer',
                })
              : pending()
                ? inputAction(sendPending, {
                    owner: pending()!.id,
                    text: pending()!.draft(),
                    expected: pending()!.confirmation(),
                  })
                : undefined
      }
      style={{
        ...iconSlotOf(theme()),
        backgroundColor: theme().colors.action,
        borderRadius: resolveThemeNominalRadius(theme(), PILL),
        ...resolveControlShadowStyle(theme(), 0.5),
      }}
      // Disabled, Send drops to the hover layer with muted ink for contrast.
      disabledStyle={{ backgroundColor: theme().surfaces.sheet.states.hover }}
    >
      <If
        when={showPrimaryLoading()}
        else={
          <Icon
            name={stopPrimary() ? 'stop' : continuationSource() !== null ? 'play' : 'send'}
            size={resolveComposerToolbarMetrics(theme(), { touch: isTouchIdiom() }).iconSize}
            color={
              primaryDisabled()
                ? theme().colors.muted
                : resolveOnSolidColor(theme().colors.action, theme()).foreground
            }
          />
        }
      >
        <LoadingIndicator
          size={resolveComposerToolbarMetrics(theme(), { touch: isTouchIdiom() }).iconSize}
          color={theme().colors.muted}
        />
      </If>
    </Button>
  );
  const noticeToastId = `composer.${nextComposerToastOwner++}.notice`;
  let lastNoticeKey = '';
  effect(() => {
    const session = props.session();
    const message = session?.notice() ?? '';
    const key = session && message ? `${session.sessionId}:${message}` : '';
    if (!key) {
      lastNoticeKey = '';
      return;
    }
    if (key === lastNoticeKey) return;
    lastNoticeKey = key;
    toast.show({ id: noticeToastId, tone: 'info', message });
  });
  cleanup(() => {
    if (lastNoticeKey) toast.dismiss(noticeToastId);
  });

  const shelfStatus = (): ComposerShelfStatus | null => {
    const session = props.session();
    const external = props.shelfStatus?.() ?? null;
    const sessionError = session?.error() ?? '';
    if (sessionError) {
      const recoveryAction = external?.action ?? external?.secondaryAction;
      return {
        tone: 'danger',
        message: sessionError,
        action: recoveryAction ? { ...recoveryAction, primary: true } : undefined,
        onDismiss: () => session?.dismissError(),
      };
    }
    if (external?.tone === 'danger') return external;
    const mcp = session?.projectMcp;
    if (mcp && !mcp.proposal() && mcp.error()) {
      return {
        tone: 'danger',
        message: mcp.error(),
        onDismiss: mcp.pending() ? undefined : mcp.dismiss,
      };
    }
    if (external) return external;
    if (platform.idiom !== 'terminal' && session?.connected() && warning()) {
      return { tone: 'warning', message: warning() };
    }
    if (mcp && !mcp.proposal() && mcp.notice()) {
      return { tone: 'info', message: mcp.notice() };
    }
    return null;
  };

  const microphoneStatus = (): ComposerShelfStatus | null => {
    const state = dictation();
    const permission = state?.permission();
    if (!dictationPreferences.enabled() || !state || !permission) return null;
    const request = permission === 'request';
    return {
      tone: 'info',
      message: tr(request ? 'dictation.permission.required' : microphonePermissionKey()),
      action: {
        label: tr(
          request ? 'Allow' : platform.os === 'windows' ? 'Open settings' : 'Open System Settings',
        ),
        disabled: state.authorizing(),
        onPress: () => void state.authorize(),
      },
      onDismiss: state.dismissPermission,
    };
  };
  const dictationErrorStatus = (): ComposerShelfStatus | null => {
    const detail = dictationError();
    if (!detail) return null;
    return {
      tone: 'danger',
      message: detail,
      onDismiss: () => dictationError.set(''),
    };
  };
  const shelfStatuses = (): readonly ComposerShelfStatus[] => {
    const rows: ComposerShelfStatus[] = [];
    const primary = shelfStatus();
    if (primary) rows.push(primary);
    const mic = microphoneStatus();
    if (mic) rows.push(mic);
    const retry = dictationPreferences.enabled() ? dictationRetryStatus(dictation()) : null;
    if (retry) rows.push(retry);
    const err = dictationErrorStatus();
    if (err) rows.push(err);
    return rows;
  };
  const detailsVisibleSession = signal<string | null>(null);
  const hasShelf = () => {
    if (shelfStatuses().length > 0) return true;
    const current = props.session();
    if (current === null) return false;
    const goal = current.goal?.view()?.current;
    if (goal && !goal.dismissed) return true;
    if (current.sends().length > 0) return true;
    if (current.queue.snapshot()?.entries.some((entry) => entry.kind === 'followup')) return true;
    return detailsVisibleSession() === current.sessionId;
  };

  return (
    <View
      style={{
        flex: hero() ? 1 : 'initial',
        flexShrink: 1,
        minHeight: 0,
        justifyContent: 'center',
        ...COMPOSER_COLUMN_STYLE,
        paddingTop: 0,
        paddingBottom: platform.idiom === 'terminal' ? (hero() ? 16 : 8) : hero() ? 16 : 13,
      }}
    >
      <If when={hero() && platform.idiom !== 'terminal'}>
        <View style={[{ flexGrow: 1, flexShrink: 1, flexBasis: 0 }, { pointerEvents: 'none' }]} />
      </If>
      <If when={hero()}>
        {/* The completion menu opens over the hero: it steps aside rather than show cut. */}
        <View
          testID="composer-hero"
          style={{
            flexShrink: 0,
            gap: compactWindow() ? 8 : 16,
            // The tray's band counts toward the space under the hero, so the field sits where
            // it would without one.
            paddingBottom:
              12 - (platform.idiom === 'terminal' || !hasShelf() ? 0 : COMPOSER_TRAY_INSET),
            ...(platform.idiom === 'terminal'
              ? {}
              : {
                  opacity: completion.opened() === null ? 1 : 0,
                  pointerEvents: completion.opened() === null ? 'auto' : 'none',
                  transitionProperty: 'opacity',
                  transitionDuration: 120,
                }),
          }}
        >
          <View
            style={{
              flexDirection: platform.idiom === 'terminal' ? 'row' : 'column',
              flexWrap: platform.idiom === 'terminal' ? 'wrap' : 'nowrap',
              alignItems: 'center',
              justifyContent: 'center',
              gap: platform.idiom === 'terminal' ? 12 : 4,
              paddingTop: compactWindow() ? 8 : 16,
              paddingBottom: compactWindow() ? 8 : 16,
            }}
          >
            <If when={windowSize().height >= 336}>
              {platform.idiom === 'terminal' ? (
                <Image src={logo} style={[{ width: 32, height: 32 }, { objectFit: 'contain' }]} />
              ) : (
                <HeroMark testID="composer-hero-mark" size={compactWindow() ? 36 : 56} />
              )}
            </If>
            <Text
              style={
                platform.idiom === 'terminal'
                  ? {
                      color: theme().colors.text,
                      fontSize: 26,
                      lineHeight: 32,
                      fontWeight: FONT_WEIGHTS.medium,
                    }
                  : {
                      ...resolveDisplayTextStyle(theme()),
                      ...(compactWindow() ? { fontSize: FONT_SIZES.heading, lineHeight: 28 } : {}),
                      color: theme().colors.text,
                      textAlign: 'center',
                    }
              }
            >
              {tr('Make something remarkable')}
            </Text>
          </View>
          {/* The desktop keeps the workspace in the toolbar and asks only for a missing connection. */}
          <If when={platform.idiom === 'terminal'}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'center',
                flexWrap: 'wrap',
                gap: 8,
              }}
            >
              <If when={!workspaceHidden()}>{workspaceControl()}</If>
              <Button
                emphasis="quiet"
                accessibilityLabel={tr('Connections & models')}
                onPress={props.settings}
                style={{
                  ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                }}
              >
                <Text style={{ color: theme().colors.muted, fontSize: FONT_SIZES.secondary }}>
                  {tr('Connections & models')}
                </Text>
              </Button>
            </View>
          </If>
        </View>
      </If>
      {props.request}
      <Each of={props.session() ? [props.session()!] : []} key={(session) => session.sessionId}>
        {(session) => <ProjectMcp owner={session().projectMcp} />}
      </Each>
      <If when={props.session() !== null}>{props.aboveTray}</If>
      <View
        style={{ flexShrink: 0, ...resolveComposerTrayStyle(theme(), COMPOSER_CORNER, hasShelf()) }}
      >
        <If when={props.session() === null && shelfStatuses().length > 0}>
          <ComposerShelf inset={COMPOSER_CORNER}>
            <Each of={shelfStatuses()} key="index">
              {(item, index) => (
                <ComposerShelfRow
                  tone={item().tone}
                  message={item().message}
                  detail={item().detail}
                  action={item().action}
                  secondaryAction={item().secondaryAction}
                  onDismiss={item().onDismiss}
                  divided={index() + 1 < shelfStatuses().length}
                />
              )}
            </Each>
          </ComposerShelf>
        </If>
        <Each of={props.session() ? [props.session()!] : []} key={(session) => session.sessionId}>
          {(session) => {
            const owner = session();
            return (
              <View>
                <ComposerDetails
                  session={owner}
                  statuses={shelfStatuses}
                  onVisibleChange={(visible) => {
                    if (visible) {
                      detailsVisibleSession.set(owner.sessionId);
                    } else if (untracked(detailsVisibleSession) === owner.sessionId) {
                      detailsVisibleSession.set(null);
                    }
                  }}
                />
              </View>
            );
          }}
        </Each>
        <View
          ref={(node) => {
            composerCardRef = node;
          }}
          onFocusIn={() => cardFocused.set(true)}
          onFocusOut={() => cardFocused.set(false)}
          accessibilityLabel={tr('Conversation composer')}
          style={{
            flexShrink: 0,
            ...(platform.idiom === 'terminal'
              ? {
                  backgroundColor: theme().colors.raised,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.line,
                }
              : resolveComposerFieldStyle(theme(), {
                  focused: editorFocused(),
                  standalone: !hasShelf(),
                })),
            borderRadius: cardRadius(),
            ...(fileDragging() ? { borderColor: theme().colors.accent } : {}),
            ...(platform.idiom === 'terminal'
              ? {
                  paddingHorizontal: 16,
                  paddingTop: 12,
                  paddingBottom: 8,
                  gap: 12,
                }
              : { paddingHorizontal: 10, paddingTop: 11, paddingBottom: 10, gap: 8 }),
            minHeight: hero() && !compactWindow() ? 104 : undefined,
          }}
        >
          <Each
            of={props.session() ? [props.session()!] : (pending(), [null])}
            key={(owner) => owner?.sessionId ?? pending()?.id ?? 'no-session'}
          >
            {(session) => {
              const owner = session();
              const local = owner === null ? pending() : null;
              const path = signal('');
              const editor = signal<ComposerEditor | null>(null);
              const selection = signal({ start: 0, end: 0 });
              if (supportsDictation() && (owner || local)) {
                const target = attachDictation(owner?.sessionId ?? local!.id, {
                  editor,
                  selection,
                  draft: () => (owner ?? local!).draft(),
                  quotes: owner?.quotes,
                  active: () => props.active() && (!owner || owner.editable()),
                  send: (text, previous) => {
                    const target = owner ?? local!;
                    if (!props.active() || (props.session() ?? pending()) !== target) return;
                    // The native editor can acknowledge replacement before its change event arrives.
                    if (target.draft() === previous) target.changeDraft(text);
                    if (target.draft() !== text || sendDisabled()) return;
                    if (owner) {
                      completion.send({
                        owner: owner.sessionId,
                        text,
                        backend: owner.backend(),
                        attachments: owner.attachments.ids(),
                        quotes: owner.quotes(),
                        delivery: 'steer',
                      });
                    } else if (local) completion.submitPending(local, text, local.confirmation());
                  },
                  error: (reason) => {
                    if (reason instanceof UiError) dictationError.set(reason.text);
                    else dictationError.set(errorMessage(reason) || message('Dictation'));
                  },
                });
                dictation.set(target);
                cleanup(() => {
                  target.detach();
                  dictationError.set('');
                  if (dictation() === target) dictation.set(null);
                });
              }
              const paste = local
                ? createComposerPaste({
                    owner: pending,
                    active: props.active,
                    editor: (target) => (target === local ? editor() : null),
                    selection,
                    composing: completion.composing,
                    dismiss: completion.close,
                  })
                : null;
              if (local && paste) {
                paste.bindClipboard();
                const drop = (event: {
                  uris: string[];
                  files?: {
                    file: File | null;
                    name: string;
                    type: string;
                    size: number;
                    status?: string;
                  }[];
                }) => paste.drop(local, event);
                pendingDrop = drop;
                cleanup(() => {
                  if (pendingDrop === drop) pendingDrop = null;
                });
              }
              const focusEditor = () => {
                if (owner?.editable() || local) editor()?.focus();
              };
              // Undo, selection and queued native events belong to this session.
              // Hero/history and responsive layout never replace this editor.
              return (
                <>
                  {/* A sibling backdrop leaves the Input and toolbar's native
                      pointer owners intact. Native focus retains its selection. */}
                  <View
                    role="button"
                    accessibilityLabel={
                      owner || local
                        ? tr('Focus message composer')
                        : tr('Choose workspace from composer card')
                    }
                    focusable={owner === null && local === null}
                    disabled={owner !== null && !owner.editable()}
                    onPress={
                      owner || local ? inputAction(focusEditor, null) : props.chooseWorkspace
                    }
                    style={{
                      position: 'absolute',
                      left: 0,
                      right: 0,
                      top: 0,
                      bottom: 0,
                    }}
                    focusStyle={{
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.accent,
                      borderRadius: cardRadius(),
                    }}
                  />
                  <View
                    style={[
                      platform.idiom === 'terminal'
                        ? { gap: 8 }
                        : {
                            gap: 4,
                            flexGrow: 1,
                            paddingHorizontal: 6,
                          },
                      { pointerEvents: 'box-none' },
                    ]}
                  >
                    <If when={owner !== null}>
                      <DraftAttachments
                        draft={owner!.attachments}
                        preview={owner!.previewImage}
                        openAttachment={owner!.openAttachment}
                      />
                      <DraftQuotes
                        owner={owner!}
                        focusEditor={focusEditor}
                        send={() => {
                          if (!listening()) completion.submit(owner!, { text: owner!.draft() });
                        }}
                      />
                    </If>
                    <If when={local !== null}>
                      <StagedAttachments
                        files={local?.files() ?? []}
                        remove={(id) => local?.removeFile(id)}
                      />
                      <If when={local?.picking()}>
                        {(() => {
                          const pickerFocused = signal(false);
                          const isTerminal = () => theme().terminal;
                          return (
                            <View
                              style={{
                                flexDirection: 'row',
                                flexWrap: 'wrap',
                                alignItems: 'center',
                                gap: isTerminal() ? 8 : 6,
                                paddingLeft: isTerminal() ? 8 : 10,
                                paddingRight: 4,
                                paddingVertical: isTerminal() ? 0 : 4,
                                borderRadius: resolveThemeNominalRadius(
                                  theme(),
                                  isTerminal() ? 4 : 10,
                                ),
                                backgroundColor: isTerminal()
                                  ? theme().colors.background
                                  : theme().surfaces.group.background,
                                borderWidth: theme().geometry.lineWidth,
                                borderColor: pickerFocused()
                                  ? theme().colors.accent
                                  : theme().colors.lineSoft,
                              }}
                            >
                              <View
                                style={{
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  gap: isTerminal() ? 8 : 6,
                                  flexGrow: 1,
                                  flexShrink: 1,
                                  flexBasis: isTerminal() ? 120 : 140,
                                  minWidth: 0,
                                }}
                              >
                                <Icon
                                  name="paperclip"
                                  size={isTerminal() ? 16 : 14}
                                  color={theme().colors.muted}
                                />
                                <Input
                                  accessibilityLabel={tr('Attachment path')}
                                  placeholder={tr('Absolute file path…')}
                                  onFocus={() => pickerFocused.set(true)}
                                  onBlur={() => pickerFocused.set(false)}
                                  style={{
                                    ...captionStyleOf(theme()),
                                    ...(isTouchIdiom() ? { fontSize: 16, lineHeight: 22 } : {}),
                                    flex: 1,
                                    minWidth: 0,
                                    height: isTerminal() ? 16 : isTouchIdiom() ? 32 : 26,
                                    minHeight: isTerminal() ? 16 : isTouchIdiom() ? 32 : 26,
                                    paddingVertical: 0,
                                    color: theme().colors.text,
                                    placeholderColor: theme().colors.muted,
                                  }}
                                  autoFocus={!isTouchIdiom()}
                                  value={path()}
                                  onChange={({ value }) => path.set(value)}
                                  onSubmit={() => {
                                    if (path().trim())
                                      local?.intake({ kind: 'files', paths: [path().trim()] });
                                  }}
                                />
                              </View>
                              <View
                                style={{
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  gap: 4,
                                  marginLeft: 'auto',
                                  maxWidth: '100%',
                                  minWidth: 0,
                                  flexShrink: 1,
                                }}
                              >
                                <Button
                                  emphasis="subtle"
                                  accessibilityLabel={tr('Upload selected file')}
                                  tooltip={renderTip(() => tr('Upload selected file'))}
                                  disabled={!path().trim()}
                                  onPress={() => {
                                    if (path().trim())
                                      local?.intake({ kind: 'files', paths: [path().trim()] });
                                  }}
                                  style={{
                                    height: isTerminal() ? 16 : isTouchIdiom() ? 32 : 26,
                                    minHeight: isTerminal() ? 16 : isTouchIdiom() ? 32 : 26,
                                    paddingVertical: 0,
                                    paddingHorizontal: isTerminal() ? 8 : 10,
                                    borderRadius: resolveThemeNominalRadius(
                                      theme(),
                                      isTerminal() ? 4 : PILL,
                                    ),
                                    borderWidth: theme().geometry.lineWidth,
                                    borderColor: path().trim()
                                      ? theme().colors.line
                                      : theme().colors.lineSoft,
                                    alignItems: 'center',
                                    justifyContent: 'center',
                                    maxWidth: '100%',
                                    minWidth: 0,
                                    flexShrink: 1,
                                    overflow: 'hidden',
                                  }}
                                >
                                  <Text
                                    style={[
                                      {
                                        fontSize: FONT_SIZES.small,
                                        lineHeight: 16,
                                        fontWeight: FONT_WEIGHTS.medium,
                                        color: path().trim()
                                          ? theme().colors.text
                                          : theme().colors.muted,
                                      },
                                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                                    ]}
                                  >
                                    {tr('Upload selected file')}
                                  </Text>
                                </Button>
                                <Button
                                  emphasis="quiet"
                                  accessibilityLabel={tr('Close attachment picker')}
                                  tooltip={renderTip(() => tr('Close picker'))}
                                  onPress={() => local?.openPicker(false)}
                                  style={{
                                    width: isTerminal() ? 24 : isTouchIdiom() ? 32 : 24,
                                    minHeight: isTerminal() ? 16 : isTouchIdiom() ? 32 : 24,
                                    height: isTerminal() ? 16 : isTouchIdiom() ? 32 : 24,
                                    paddingHorizontal: 0,
                                    paddingVertical: 0,
                                    borderRadius: resolveThemeNominalRadius(
                                      theme(),
                                      isTerminal() ? 4 : PILL,
                                    ),
                                    alignItems: 'center',
                                    justifyContent: 'center',
                                    flexShrink: 0,
                                  }}
                                >
                                  <Icon
                                    name="close"
                                    size={isTerminal() ? 16 : 13}
                                    color={theme().colors.muted}
                                  />
                                </Button>
                              </View>
                            </View>
                          );
                        })()}
                      </If>
                    </If>
                    <View
                      style={{
                        minHeight:
                          platform.idiom === 'terminal'
                            ? hero() && !compactWindow()
                              ? 40
                              : 24
                            : hero() && !compactWindow()
                              ? 2 * bodyStyleOf(theme()).lineHeight
                              : bodyStyleOf(theme()).lineHeight,
                        maxHeight: compactWindow() ? 64 : 144,
                      }}
                    >
                      <RichInput
                        ref={(node) => {
                          editor.set(node);
                          const target = owner ?? local;
                          const applyEditorInsert = async (
                            computeEdit: (
                              text: string,
                              currentSelection: Selection,
                            ) => { start: number; end: number; text: string },
                          ): Promise<ComposerReferenceInsertResult> => {
                            if (
                              !target ||
                              (props.session() ?? pending()) !== target ||
                              (owner && !owner.editable()) ||
                              (local && local.sending())
                            ) {
                              return 'rejected';
                            }
                            if (node.composing() || completion.composing()) return 'composing';
                            const text = target.draft();
                            const currentSelection = selection();
                            if (!validSelection(text, currentSelection)) return 'rejected';
                            const edit = computeEdit(text, currentSelection);
                            completion.close();
                            let applied: boolean;
                            try {
                              applied = await node.replaceRange({
                                ...edit,
                                expectedText: text,
                                expectedSelection: currentSelection,
                              });
                            } catch {
                              return 'rejected';
                            }
                            if ((props.session() ?? pending()) !== target) return 'rejected';
                            if (!applied) {
                              return node.composing() || completion.composing()
                                ? 'composing'
                                : 'rejected';
                            }
                            node.focus();
                            return 'applied';
                          };
                          props.attach({
                            focus: () => node.focus(),
                            blur: () => {
                              if (untracked(editorFocused)) node.blur();
                            },
                            bindKey: (key, action, options) => node.bindKey(key, action, options),
                            insertReference: (token: string) =>
                              applyEditorInsert((text, currentSelection) =>
                                referenceEdit(text, currentSelection, null, token),
                              ),
                            insertText: (content: string) =>
                              applyEditorInsert((text, currentSelection) =>
                                insertPromptTemplateEdit(text, currentSelection, content),
                              ),
                          });
                          node.bindKey('mod+u', toggleAttachments);
                          completion.attach(owner?.sessionId ?? null, node);
                          editorSelection.set({ start: 0, end: 0 });
                          historyCursor.set(null);
                          const targetId = owner?.sessionId ?? local?.id ?? null;
                          predictionEditor.set(targetId ? { owner, targetId, node } : null);
                        }}
                        onEscape={escapeComposer}
                        testID="message"
                        accessibilityLabel={tr('Message composer')}
                        autoFocus={!isTouchIdiom() && (owner !== null || local !== null)}
                        value={owner?.draft() ?? local?.draft() ?? ''}
                        readonly={owner ? !owner.editable() : !local || local.sending()}
                        onChange={
                          owner
                            ? ({ value }) => completion.change(owner, value)
                            : local
                              ? ({ value }) => completion.change(local, value)
                              : undefined
                        }
                        onPaste={
                          owner
                            ? (event) => completion.paste(owner, event)
                            : local
                              ? (event) => paste?.paste(local, event)
                              : undefined
                        }
                        onFileDrop={
                          owner
                            ? (event) => {
                                draggingOverEditor.set(false);
                                completion.drop(owner, event);
                              }
                            : local
                              ? (event) => {
                                  draggingOverEditor.set(false);
                                  paste?.drop(local, event);
                                }
                              : undefined
                        }
                        onFileDragEnter={
                          owner || local ? () => draggingOverEditor.set(true) : undefined
                        }
                        onFileDragLeave={
                          owner || local ? () => draggingOverEditor.set(false) : undefined
                        }
                        onFocus={() => {
                          editorFocused.set(true);
                          if (owner) completion.pasteFocus(owner);
                          else if (local) paste?.focus(local);
                        }}
                        onBlur={() => {
                          editorFocused.set(false);
                          if (owner) completion.pasteBlur(owner);
                          else if (local) paste?.blur(local);
                        }}
                        onSelectionChange={(event) => {
                          selection.set({ ...event });
                          editorSelection.set({ ...event });
                          if (owner) {
                            historyCursor.set(
                              touchPromptHistoryCursor(historyCursor(), owner.draft(), event),
                            );
                          }
                          const target = owner ?? local;
                          if (target) completion.selection(target, event);
                        }}
                        onCaretMove={
                          owner
                            ? (event) => completion.caret(owner, event)
                            : local
                              ? (event) => completion.caret(local, event)
                              : undefined
                        }
                        onSubmit={
                          owner
                            ? (event) => {
                                if (listening()) return;
                                const suggestion = suggestedMessage();
                                if (suggestion && event.text === '')
                                  acceptSuggestedMessage({
                                    targetId: owner.sessionId,
                                    sourceTurnId: suggestion.sourceTurnId,
                                    text: suggestion.text,
                                  });
                                else completion.submit(owner, event);
                              }
                            : local
                              ? (event) => {
                                  if (listening()) return;
                                  const suggestion = suggestedMessage();
                                  if (suggestion && event.text === '')
                                    acceptSuggestedMessage({
                                      targetId: local.id,
                                      sourceTurnId: suggestion.sourceTurnId,
                                      text: suggestion.text,
                                    });
                                  else completion.submitPending(local, event.text);
                                }
                              : undefined
                        }
                        placeholder={
                          suggestedMessage() !== null
                            ? ''
                            : props.messageTarget?.()
                              ? tr('Message “{title}”…', { title: props.messageTarget()! })
                              : owner || local
                                ? (owner?.promptHistory?.().length ?? 0) > 0
                                  ? tr('@ reference · $ skills · / commands · ↑ history')
                                  : tr('@ reference · $ skills · / commands')
                                : tr('Choose a workspace to begin…')
                        }
                        fill={(owner !== null || local !== null) && suggestedMessage() !== null}
                        style={[
                          {
                            minHeight: 0,
                            flexGrow: 1,
                            flexShrink: 1,
                            color: theme().colors.text,
                            ...bodyStyleOf(theme()),
                            ...((owner !== null || local !== null) && suggestedMessage() !== null
                              ? {
                                  position: 'absolute',
                                  top: 0,
                                  bottom: 0,
                                  left: 0,
                                  right: 0,
                                }
                              : {}),
                          },
                          { pointerEvents: owner || local ? 'auto' : 'none' },
                        ]}
                      />
                      <If when={(owner !== null || local !== null) && suggestedMessage() !== null}>
                        <SuggestedMessageRise
                          text={() => suggestedMessage()?.text ?? ''}
                          onAccept={inputAction(acceptSuggestedMessage, {
                            targetId: owner?.sessionId ?? local!.id,
                            sourceTurnId: suggestedMessage()!.sourceTurnId,
                            text: suggestedMessage()!.text,
                          })}
                        />
                      </If>
                    </View>
                  </View>
                </>
              );
            }}
          </Each>
          <If when={listening() && dictation()?.hasLivePreview()}>
            <View style={{ paddingBottom: 6 }}>
              <DictationLivePreview state={dictation()!} />
            </View>
          </If>
          <ToolbarCompactProvider value={narrowToolbar}>
            <View
              onLayout={
                platform.idiom === 'terminal'
                  ? undefined
                  : ({ bounds }) => toolbarWidth.set(bounds.size.width)
              }
              style={[
                {
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: platform.idiom === 'terminal' ? 8 : 4,
                },
                { pointerEvents: 'box-none' },
              ]}
            >
              <If when={listening()}>
                <DictationBar state={dictation()!} />
              </If>
              <If when={!listening()}>
                <Button
                  emphasis="quiet"
                  ref={completion.addButton}
                  onPress={inputAction(completion.toggleAdd, {
                    owner: props.session()?.sessionId ?? pending()?.id ?? null,
                  })}
                  accessibilityLabel={tr('Add to message')}
                  tooltip={renderTip(() => tr('Add to message'))}
                  disabled={
                    completion.composing() ||
                    (pending() ? pending()!.sending() : !props.session()?.editable())
                  }
                  style={{
                    ...iconSlotOf(theme()),
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                  }}
                  hoverStyle={{ backgroundColor: theme().surfaces.sheet.states.hover }}
                  activeStyle={{ backgroundColor: theme().surfaces.sheet.states.press }}
                >
                  <Icon
                    name="plus"
                    size={
                      resolveComposerToolbarMetrics(theme(), { touch: isTouchIdiom() }).iconSize
                    }
                    color={theme().colors.secondary}
                  />
                </Button>
                <If when={platform.idiom === 'terminal'}>
                  <If when={!externalAgent()}>
                    <SessionPermissionsSelect
                      owner={props.session()?.permissions ?? null}
                      pending={pending()?.permissions ?? null}
                    />
                  </If>
                  <If when={props.session() !== null || pending() !== null}>
                    <View
                      style={[
                        {
                          flex: 1,
                          minWidth: 0,
                          flexDirection: 'row',
                          alignItems: 'center',
                        },
                        { pointerEvents: 'box-none' },
                      ]}
                    >
                      {props.role}
                      {props.models}
                    </View>
                  </If>
                  <If when={props.session() === null && pending() === null}>
                    <View style={[{ flex: 1 }, { pointerEvents: 'none' }]} />
                  </If>
                </If>
                <If when={platform.idiom !== 'terminal'}>
                  <Each<ComposerToolbarSlot>
                    of={composerToolbar.layout()}
                    key={(slot: ComposerToolbarSlot) => slot}
                  >
                    {(item) => {
                      const slot = item();
                      if (slot === 'spacer') {
                        return (
                          <View style={[{ flex: 1, minWidth: 0 }, { pointerEvents: 'none' }]} />
                        );
                      }
                      if (slot === 'permissions') {
                        return (
                          <If when={!externalAgent()}>
                            <SessionPermissionsSelect
                              owner={props.session()?.permissions ?? null}
                              pending={pending()?.permissions ?? null}
                            />
                          </If>
                        );
                      }
                      if (slot === 'workspace') {
                        return <If when={hero() && !workspaceHidden()}>{workspaceControl()}</If>;
                      }
                      if (slot === 'usage') {
                        return (
                          <If when={props.session() !== null || pending() !== null}>
                            {props.usageLimits}
                          </If>
                        );
                      }
                      if (slot === 'context') {
                        return (
                          <If when={props.session()?.contextUsage?.()}>
                            <ContextGauge usage={() => props.session()!.contextUsage!()!} />
                          </If>
                        );
                      }
                      if (slot === 'role') {
                        return (
                          <If
                            when={
                              composerToolbar.rolePicker() &&
                              (props.session() !== null || pending() !== null)
                            }
                          >
                            {props.role}
                          </If>
                        );
                      }
                      return (
                        <If when={props.session() !== null || pending() !== null}>
                          <View
                            style={[
                              {
                                minWidth: 0,
                                flexShrink: 1,
                                flexDirection: 'row',
                                alignItems: 'center',
                              },
                              { pointerEvents: 'box-none' },
                            ]}
                          >
                            {props.models}
                          </View>
                        </If>
                      );
                    }}
                  </Each>
                </If>
                <If when={dictation() !== null && dictationPreferences.enabled()}>
                  <Button
                    emphasis="quiet"
                    accessibilityLabel={tr('Dictate a message')}
                    tooltip={renderTip(() => tr('Dictate a message'))}
                    disabled={
                      completion.composing() ||
                      (pending() ? pending()!.sending() : !props.session()?.editable())
                    }
                    onPress={() => {
                      dictationError.set('');
                      dictation()?.startFromComposer();
                    }}
                    style={{
                      ...iconSlotOf(theme()),
                      borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    }}
                  >
                    <Icon
                      name="mic"
                      size={
                        resolveComposerToolbarMetrics(theme(), { touch: isTouchIdiom() }).iconSize
                      }
                      color={theme().colors.secondary}
                    />
                  </Button>
                </If>
                <If when={running() && hasContent()} else={primaryButton()}>
                  <ContextMenu
                    offset={8}
                    margin={8}
                    popupStartingStyle={
                      dropdownMotionConfig(theme(), 'top', 'end').popupStartingStyle
                    }
                    popupEndingStyle={dropdownMotionConfig(theme(), 'top', 'end').popupEndingStyle}
                    popupStyle={[
                      floatingSurfaceStyle(theme()),
                      dropdownMotionConfig(theme(), 'top', 'end').popupTransitionStyle,
                    ]}
                    trigger={primaryButton()}
                  >
                    <Each
                      of={running() && hasContent() ? [props.session()!] : []}
                      key={(owner) => owner.sessionId}
                    >
                      {(owner) => (
                        <>
                          <MenuItem
                            accessibilityLabel={tr('Add to queue')}
                            disabled={sendDisabled() || completion.isCommand()}
                            onSelect={inputAction(completion.send, {
                              owner: owner().sessionId,
                              text: owner().draft(),
                              backend: owner().backend(),
                              attachments: owner().attachments.ids(),
                              quotes: owner().quotes(),
                              delivery: 'queue' as const,
                            })}
                            style={resolveMenuRowStyle(theme())}
                            hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                            focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                          >
                            <Icon name="queue" color={theme().colors.secondary} />
                            <Text
                              style={{ ...captionStyleOf(theme()), color: theme().colors.text }}
                            >
                              {tr('Add to queue')}
                            </Text>
                          </MenuItem>
                          <MenuItem
                            accessibilityLabel={
                              owner().stopping() ? tr('Stopping…') : tr('Stop response')
                            }
                            disabled={owner().stopping()}
                            onSelect={inputAction(owner().stop, owner().run())}
                            style={resolveMenuRowStyle(theme())}
                            hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                            focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                          >
                            <Icon name="stop" color={theme().colors.secondary} />
                            <Text
                              style={{
                                ...captionStyleOf(theme()),
                                color: theme().colors.text,
                                flex: 1,
                              }}
                            >
                              {tr('Stop response')}
                            </Text>
                            <Text
                              style={{
                                ...resolveMenuDetailTextStyle(theme()),
                                color: theme().colors.muted,
                              }}
                            >
                              Esc
                            </Text>
                          </MenuItem>
                        </>
                      )}
                    </Each>
                  </ContextMenu>
                </If>
              </If>
            </View>
          </ToolbarCompactProvider>
          <FileDropHint visible={fileDragging()} radius={cardRadius()} />
          <ComposerCompletion state={completion} />
        </View>
        {/* The terminal reserves the warning row so the composer never jumps;
            on the desktop warnings dock into ComposerShelf above the card. */}
        <If when={platform.idiom === 'terminal'}>
          <View style={{ minHeight: 24, paddingTop: 8 }}>
            <If when={props.session()?.connected() && warning()}>
              <Text
                style={{ color: theme().colors.warning, ...resolveMenuDetailTextStyle(theme()) }}
              >
                {warning()}
              </Text>
            </If>
          </View>
        </If>
        <If when={platform.idiom === 'terminal' && props.session()?.metrics()}>
          <Text
            style={[
              { color: theme().colors.muted, fontSize: FONT_SIZES.small, paddingTop: 4 },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {props.session()?.metrics()}
          </Text>
        </If>
      </View>
      <If when={hero() && platform.idiom !== 'terminal'}>
        <View
          style={{
            flexGrow: 1,
            flexShrink: 1,
            flexBasis: 0,
            // NSH defaults minHeight to 0 (Yoga semantics); keep the CTA floor independent of
            // noConnections() so delayed connection reads never shift the hero on 640x480 windows.
            minHeight: compactWindow() ? 100 : 112,
            alignItems: 'center',
            justifyContent: 'flex-start',
          }}
        >
          <If when={noConnections()}>
            <View
              style={{
                alignItems: 'center',
                gap: compactWindow() ? 8 : 12,
                paddingTop: compactWindow() ? 16 : 20,
                opacity: completion.opened() === null ? 1 : 0,
                pointerEvents: completion.opened() === null ? 'auto' : 'none',
                transitionProperty: 'opacity',
                transitionDuration: 120,
              }}
            >
              <Text
                style={{
                  color: theme().colors.muted,
                  fontSize: FONT_SIZES.secondary,
                  textAlign: 'center',
                  maxWidth: 420,
                }}
              >
                {tr(
                  'Conversations need a model. Add a connection with your API key or account first.',
                )}
              </Text>
              <Button
                accessibilityLabel={tr('Add a model connection')}
                onPress={props.settings}
                style={{
                  ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                  alignSelf: 'center',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                  backgroundColor: theme().colors.action,
                }}
                emphasis="primary"
              >
                <Text
                  style={{
                    color: resolveOnSolidColor(theme().colors.action, theme()).foreground,
                    fontSize: FONT_SIZES.secondary,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  {tr('Add a model connection')}
                </Text>
              </Button>
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}

function SuggestedMessageRise(props: { text: () => string; onAccept: () => void }) {
  const theme = () => useResolvedTheme();
  const rise = createRiseMotion({
    distance: inputStyleOf(theme()).fontSize * STREAM_TOKENS.rise.distanceEm,
    initialVisible: false,
  });
  let lastText = '';

  effect(() => {
    const next = props.text();
    if (!next || next === lastText) return;
    lastText = next;
    rise.play();
  });

  const terminal = () => theme().terminal;

  return (
    <View
      style={[
        {
          opacity: rise.opacity,
          transform: [{ translateY: rise.translateY }],
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          rowGap: terminal() ? 0 : 4,
          columnGap: terminal() ? 8 : 6,
          minHeight: inputStyleOf(theme()).lineHeight,
          maxHeight: compactWindow() ? 64 : 144,
          overflow: 'hidden',
        },
        { pointerEvents: 'box-none' },
      ]}
    >
      <Text
        accessibilityLabel={tr('Suggested message: {message}', {
          message: props.text(),
        })}
        style={[
          {
            ...inputStyleOf(theme()),
            paddingLeft: terminal() ? 0 : 2,
            color: `${theme().colors.muted}a6`,
            flexShrink: 1,
          },
          {
            numberOfLines: compactWindow() ? (isTouchIdiom() ? 1 : 2) : 5,
            textOverflow: 'ellipsis',
            pointerEvents: 'none',
          },
        ]}
      >
        {props.text()}
      </Text>
      <Button
        emphasis="bare"
        accessibilityLabel={tr('Use suggested message')}
        tooltip={
          terminal() || isTouchIdiom() ? undefined : <Tooltip content={tr('Press Tab to accept')} />
        }
        onPress={props.onAccept}
        style={
          terminal()
            ? {
                minHeight: 16,
                paddingHorizontal: 8,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
                backgroundColor: theme().colors.raised,
                justifyContent: 'center',
                alignItems: 'center',
              }
            : {
                height: isTouchIdiom() ? 32 : 19,
                minHeight: isTouchIdiom() ? 32 : 19,
                paddingHorizontal: isTouchIdiom() ? 10 : 6,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), 5),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.group.background,
                justifyContent: 'center',
                alignItems: 'center',
              }
        }
        hoverStyle={
          terminal()
            ? undefined
            : {
                backgroundColor: layeredColor(
                  theme().surfaces.group.background,
                  theme().colors.text,
                  'hover',
                  theme().dark,
                  theme().highContrast,
                ),
                borderColor: theme().colors.line,
              }
        }
        activeStyle={
          terminal()
            ? undefined
            : {
                backgroundColor: layeredColor(
                  theme().surfaces.group.background,
                  theme().colors.text,
                  'press',
                  theme().dark,
                  theme().highContrast,
                ),
              }
        }
        focusVisibleStyle={terminal() ? { backgroundColor: theme().colors.pressed } : undefined}
      >
        <Text
          style={{
            fontSize: terminal() ? inputStyleOf(theme()).fontSize : FONT_SIZES.caption,
            lineHeight: terminal() ? inputStyleOf(theme()).lineHeight : isTouchIdiom() ? 18 : 14,
            fontWeight: FONT_WEIGHTS.medium,
            ...(terminal() ? {} : { letterSpacing: 0.2 }),
            color: terminal() ? theme().colors.secondary : theme().colors.muted,
          }}
        >
          {terminal() || isTouchIdiom() ? tr('Press Tab to accept') : 'Tab'}
        </Text>
      </Button>
    </View>
  );
}
