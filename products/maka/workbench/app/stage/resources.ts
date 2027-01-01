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
  cleanup,
  computed,
  effect,
  platform,
  signal,
  untracked,
  type JSX,
  type Signal,
  type ViewRef,
} from 'nsh';
import { moveArrayItem } from '../dragDropCore';
import type {
  QuoteRef,
  ResourceUpdate,
  StageActiveContext,
  StageOpenOptions,
  StagePromptFile,
  StageRoute,
  StageTabMeta,
  UiContributionRef,
  UiRuntime,
  UiText,
  WorkspacePath,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type {
  SelectionAskMode,
  WorkspaceAttachmentPreview,
  WorkspaceFocusTarget,
  WorkspacePullRequestTarget,
  WorkspaceResolvedFileTarget,
  WorkspaceSourceItem,
  WorkspaceViewInput,
} from '../../../../../packages/plugin-sdk/src/workspace-view.js';
import {
  createCurrentDiff,
  currentDiffTargetKey,
  type CurrentDiffModel,
  type CurrentDiffTarget,
} from '../currentDiffState';
import { createCurrentFile, type CurrentFileModel, type FileCodeNavigation } from '../CurrentFile';
import type { DiffReviewBridge } from '../CurrentDiff';
import type { Host } from '../host';
import type { BodyImageGallerySession } from '../bodyImageGallery';
import type { ImagePreview } from '../ImageThumbnail';
import type { GalleryImage, GalleryImageResolveSignal, ResolvedGalleryImage } from '../ImageViewer';
import { diskFileActions } from '../fileActions';
import type { PullRequestShown } from '../PullRequestTab';
import { registerMediaOpener, type MediaPreview } from '../viewers/mediaOpener';
import { selectionLeaveDialog } from '../viewers/SelectionAsk';
import { tr } from '../locale';
import {
  canOpenTerminalSection,
  canOpenWorkspaceResource,
  isHumanOnlyTerminalScope,
  isWorkspaceStageContribution,
  parseStageUriTarget,
  resolveTerminalBackingSession,
  shouldDispatchFileToExtensionStage,
} from './launchpadCore';
import { isRasterImagePath } from './imagePreviewCore';
import {
  appendNavStep,
  navStepForSelectedTab,
  pullRequestIdentity,
  type StageNavStep,
} from './stageHistoryCore';
import {
  type CodeDefinitionResult as AgentCodeDefinitionResult,
  type CodeHoverResult as AgentCodeHoverResult,
  type CodeLocation as AgentCodeLocation,
  type CodeReferencesResult as AgentCodeReferencesResult,
  createReviewStore,
  formatPrKey,
  type GitHubReplyCommentResult,
  parentPathOf,
  type ReviewNote,
} from '../reviewState';
import { settingsValue } from '../settingsOperations';
import { resolveTerminalFileTarget } from '../terminalLayout';
import { completed, createTerminals, terminalRunning } from '../terminalState';
import { errorText, UiError } from '../text';
import {
  createWorkspaceFiles,
  externalBasename,
  filePathKey,
  isExternalFilePath,
  isWorkspacePath,
  type WorkspaceFileAnchor,
  type WorkspaceFileTarget,
} from '../workspaceFileState';

export type ResourceSection = 'launchpad' | 'files' | 'changes' | 'terminals' | 'agent-terminals';

export type StageSectionTab = ResourceSection;

export type StageScope =
  | { readonly kind: 'session'; readonly sessionId: string }
  | { readonly kind: 'root' };

export type ResourceTab = {
  instance: number;
  identity: string;
  title: string;
} & (
  | { kind: 'file'; sessionId: string; model: CurrentFileModel }
  | { kind: 'diff'; sessionId: string; model: CurrentDiffModel }
  | { kind: 'media'; sessionId: string; media: MediaPreview }
  | {
      kind: 'pr';
      sessionId: string;
      repo?: { host: string; owner: string; repo: string };
      number: number;
      shown: PullRequestShown;
    }
  | {
      kind: 'stage';
      sessionId: string | null;
      contribution: UiContributionRef;
      tabKey: string;
      params: Signal<unknown>;
      meta: Signal<StageTabMeta>;
      activeContext: Signal<StageActiveContext | null>;
    }
);

type SelectionQuestion = NonNullable<CurrentFileModel['selectionQuestion']>;

type StageOverlayEntry = {
  id: number;
  render(): JSX.Element;
  leave?: {
    question: SelectionQuestion;
    text: string;
    decision: Promise<boolean>;
    cancel(): void;
  };
};

type ImageViewerState = {
  sessionId: string | null;
  tab?: ResourceTab;
  image: GalleryImage;
  gallery?: BodyImageGallerySession | null;
  start?: string;
  selection?: Signal<string>;
  dismiss(): void;
  close(): void;
  dispose(): void;
};

type NavStep = StageNavStep;

const isMarkdownPath = (title: string): boolean => /\.(md|markdown|mdx)$/i.test(title.trim());

const isKnownDirectoryPath = (path: WorkspaceFileTarget['path']): boolean =>
  isExternalFilePath(path) && /[\\/]$/.test(path.absolute);

const resolveUiText = (text: UiText, locale?: string): string =>
  (locale && text.translations?.[locale]) || text.fallback;

// Window presentation state only. All resource authority remains in the
// original Host selector; no session, draft or backend data is duplicated here.
export function createResources(
  host: Host,
  options: {
    runtime?: UiRuntime<JSX.Element> | null;
    sessions(): readonly string[];
    onToggle?(open: boolean): void;
    stagePanel?(): WorkspaceViewInput['stagePanel'];
    blocked(): boolean;
    directory(sessionId: string): string | undefined;
    bakaSession?(): string | null;
    hideWorkspaceTools?(sessionId: string): boolean;
    prompt?(
      sessionId: string,
      input: {
        text?: string;
        quotes?: QuoteRef[];
        files?: readonly StagePromptFile[];
        mode: 'insert' | 'send';
      },
    ): boolean;
    canPrompt?(): boolean;
    selectionAskMode?(id: string): SelectionAskMode;
    report(reason: unknown): void;
  },
) {
  const shown = signal(false);
  const fullscreen = signal(false);
  const openSections = signal<StageSectionTab[]>([]);
  const tabs = signal<ResourceTab[]>([]);
  const parked = new Map<string, ResourceTab[]>();
  const active = signal<number | ResourceSection>('launchpad');
  const focusRequest = signal(false);
  const instance = signal(0);
  const imageViewer = signal<ImageViewerState | null>(null);
  const overlays = signal<readonly StageOverlayEntry[]>([]);
  const clearOverlays = () => {
    for (const entry of overlays()) entry.leave?.cancel();
    overlays.set([]);
  };
  let nextOverlayId = 0;
  const reviewStore = createReviewStore();
  const navStack = signal<NavStep[]>([]);
  const navIndex = signal(-1);
  let navigatingHistory = false;
  let anchorNonce = 0;
  let nextInstance = 0;
  const scope = signal<StageScope | null>(null);
  const session = computed(() => {
    const current = scope();
    return current?.kind === 'session' ? current.sessionId : null;
  });
  let pendingPreview: { sessionId: string } | null = null;
  let alive = true;
  const root = signal<ViewRef | undefined>(undefined);
  const focused = signal(false);
  const headers = new Map<string, WorkspaceFocusTarget>();
  let opener: (() => boolean) | undefined;

  const closeImageViewer = () => {
    const current = untracked(imageViewer);
    if (!current) return;
    current.dismiss();
    imageViewer.set(null);
    current.dispose();
  };

  const dispose = (tab: ResourceTab) => {
    if (tab.kind !== 'media' && tab.kind !== 'pr' && tab.kind !== 'stage') tab.model.dispose();
  };

  const ensureSectionTab = (section: StageSectionTab) => {
    if (!openSections().includes(section)) {
      openSections.set([...openSections(), section]);
    }
  };

  const resetHistory = () => {
    navStack.set([]);
    navIndex.set(-1);
  };

  const recordStep = (step: NavStep) => {
    if (navigatingHistory) return;
    const next = appendNavStep(navStack(), navIndex(), step, filePathKey);
    if (!next) return;
    navStack.set(next.stack);
    navIndex.set(next.index);
  };

  const sameScope = (a: StageScope | null, b: StageScope | null): boolean => {
    if (a === b) return true;
    if (!a || !b || a.kind !== b.kind) return false;
    return a.kind === 'root' || (b.kind === 'session' && a.sessionId === b.sessionId);
  };

  const scopeForSession = (sessionId: string | null): StageScope =>
    sessionId !== null ? { kind: 'session', sessionId } : { kind: 'root' };

  const adoptScope = (next: StageScope | null) => {
    pendingPreview = null;
    const prev = scope();
    if (!sameScope(next, prev)) {
      closeImageViewer();
      clearOverlays();
      fullscreen.set(false);
      openSections.set([]);
      const drafts = tabs().filter(
        (tab) =>
          tab.kind === 'file' &&
          (tab.model.dirty() || tab.model.saving() || tab.model.selectionQuestion?.hasText()),
      );
      for (const tab of tabs()) {
        if (tab.kind === 'file' && drafts.includes(tab)) {
          tab.model.suspend();
        } else dispose(tab);
      }
      const prevSession = prev?.kind === 'session' ? prev.sessionId : null;
      const nextSession = next?.kind === 'session' ? next.sessionId : null;
      if (prevSession && drafts.length) parked.set(prevSession, drafts);
      tabs.set(nextSession ? (parked.get(nextSession) ?? []) : []);
      if (nextSession) parked.delete(nextSession);
      resetHistory();
      shown.set(false);
      active.set('launchpad');
      focusRequest.set(false);
      instance.set(instance() + 1);
      scope.set(next);
      opener = undefined;
    }
  };

  const adopt = (selected: string | null) =>
    adoptScope(selected !== null ? { kind: 'session', sessionId: selected } : null);

  effect(() => {
    const sessions = options.sessions();
    untracked(() => {
      const current = scope();
      if (current?.kind === 'session' && !sessions.includes(current.sessionId)) adoptScope(null);
      if (current?.kind === 'root' && sessions.length > 0 && fullscreen()) fullscreen.set(false);
      if (pendingPreview && !sessions.includes(pendingPreview.sessionId)) pendingPreview = null;
      for (const id of headers.keys()) if (!sessions.includes(id)) headers.delete(id);
      for (const [id, drafts] of parked)
        if (!sessions.includes(id)) {
          drafts.forEach(dispose);
          parked.delete(id);
        }
      reviewStore.pruneSessions(sessions);
    });
  });

  const stageContributionId = (contribution: UiContributionRef) =>
    JSON.stringify([contribution.instance.instance, contribution.id]);

  effect(() => {
    const rt = options.runtime;
    if (!rt || !rt.ready()) return;
    const available = new Map(
      rt.stages().map((stage) => [stageContributionId(stage), stage] as const),
    );
    untracked(() => {
      for (const [sessionId, list] of parked) {
        let changed = false;
        const kept: ResourceTab[] = [];
        for (const tab of list) {
          if (tab.kind !== 'stage') {
            kept.push(tab);
            continue;
          }
          const latest = available.get(stageContributionId(tab.contribution));
          if (!latest) {
            dispose(tab);
            changed = true;
          } else if (latest !== tab.contribution) {
            kept.push({ ...tab, contribution: latest });
            changed = true;
          } else {
            kept.push(tab);
          }
        }
        if (changed) {
          if (kept.length) parked.set(sessionId, kept);
          else parked.delete(sessionId);
        }
      }

      const currentTabs = tabs();
      let changed = false;
      let removedActive = false;
      const nextTabs: ResourceTab[] = [];
      for (const tab of currentTabs) {
        if (tab.kind !== 'stage') {
          nextTabs.push(tab);
          continue;
        }
        const latest = available.get(stageContributionId(tab.contribution));
        if (!latest) {
          if (imageViewer()?.tab === tab) closeImageViewer();
          dispose(tab);
          if (active() === tab.instance) removedActive = true;
          changed = true;
        } else if (latest !== tab.contribution) {
          nextTabs.push({ ...tab, contribution: latest });
          changed = true;
        } else {
          nextTabs.push(tab);
        }
      }
      if (!changed) return;
      tabs.set(nextTabs);
      if (removedActive) {
        const fallback = pickFallbackActive();
        if (fallback !== null) {
          active.set(fallback);
          focusRequest.set(true);
        } else {
          hide();
          opener?.();
        }
      }
    });
  });

  const admits = (sessionId: string) =>
    alive && !options.blocked() && options.sessions().includes(sessionId);

  const admitsRoot = () => alive && !options.blocked();

  const admitsScope = (target: StageScope) =>
    target.kind === 'session' ? admits(target.sessionId) : admitsRoot();

  const workspaceToolsHidden = (sessionId: string | null) =>
    sessionId !== null && (options.hideWorkspaceTools?.(sessionId) ?? false);

  const localHost = () => host.localFolderPicker !== false;

  const terminalBackingFor = (sessionId: string | null) =>
    resolveTerminalBackingSession(
      sessionId,
      options.sessions(),
      options.hideWorkspaceTools,
      options.bakaSession?.() ?? null,
    );

  const terminalBackingSession = computed(() => terminalBackingFor(session()));

  const humanOnlyTerminal = computed(() =>
    isHumanOnlyTerminalScope(session(), workspaceToolsHidden(session())),
  );

  const canOpenTerminalFor = (sessionId: string | null) =>
    canOpenTerminalSection(sessionId, terminalBackingFor(sessionId), {
      hideWorkspaceTools: workspaceToolsHidden(sessionId),
      localHost: localHost(),
    });

  const terminalSectionAllowed = computed(() => scope() !== null && canOpenTerminalFor(session()));

  const canOpenHumanQuickTerminal = (sessionId: string | null) =>
    isHumanOnlyTerminalScope(sessionId, workspaceToolsHidden(sessionId)) &&
    canOpenTerminalFor(sessionId);

  const reveal = (focus = !shown()) => {
    if (!shown()) instance.set(instance() + 1);
    if (focus) focusRequest.set(true);
    shown.set(true);
    options.stagePanel?.()?.reveal();
  };

  const activeTab = () => tabs().find((tab) => tab.instance === active());
  effect(() => {
    const current = imageViewer();
    if (!current?.sessionId) return;
    if (!admits(current.sessionId)) closeImageViewer();
  });

  const activeSelectionQuestion = () => {
    const tab = activeTab();
    return tab?.kind === 'file' ? tab.model.selectionQuestion : undefined;
  };
  const deferSelectionLeave = (proceed: () => void): boolean => {
    if (!shown()) return false;
    const tab = activeTab();
    if (tab?.kind !== 'file') return false;
    const question = tab.model.selectionQuestion;
    if (!question?.hasText()) return false;
    question.leave(() => {
      if (alive && activeTab() === tab) proceed();
    });
    return true;
  };

  const select = (target: { sessionId: string | null; instance: number }) => {
    const targetScope = scopeForSession(target.sessionId);
    if (
      !admitsScope(targetScope) ||
      !sameScope(scope(), targetScope) ||
      !tabs().some((tab) => tab.instance === target.instance && tab.sessionId === target.sessionId)
    )
      return;
    if (active() !== target.instance && deferSelectionLeave(() => select(target))) return;
    pendingPreview = null;
    closeImageViewer();
    active.set(target.instance);
    const chosen = tabs().find((t) => t.instance === target.instance);
    const step = navStepForSelectedTab(chosen, untracked);
    if (step) recordStep(step);
    reveal();
  };

  const openPullRequest = (target: WorkspacePullRequestTarget) => {
    if (!admits(target.sessionId) || workspaceToolsHidden(target.sessionId)) return;
    if (deferSelectionLeave(() => openPullRequest(target))) return;
    const identity = pullRequestIdentity(target);
    const initialTitle = target.title
      ? `#${target.number} ${target.title}`
      : `PR #${target.number}`;
    open(target.sessionId, identity, (instance) => ({
      kind: 'pr',
      instance,
      identity,
      sessionId: target.sessionId,
      title: initialTitle,
      ...(target.repo ? { repo: target.repo } : {}),
      number: target.number,
      shown: { tab: 'summary' },
    }));
    recordStep({ kind: 'pr', target });
    opener = headerOpener(target.sessionId);
  };

  const updateTabTitle = (instanceId: number, nextTitle: string) => {
    const current = tabs();
    const found = current.find((t) => t.instance === instanceId);
    if (!found || found.title === nextTitle) return;
    tabs.set(current.map((t) => (t.instance === instanceId ? { ...t, title: nextTitle } : t)));
  };

  const openInScope = (
    targetScope: StageScope,
    identity: string,
    build: (instance: number) => ResourceTab,
    focus = true,
  ) => {
    if (!admitsScope(targetScope)) return undefined;
    const wasShown = shown();
    adoptScope(targetScope);
    closeImageViewer();
    let tab = tabs().find((candidate) => candidate.identity === identity);
    if (!tab) {
      tab = build(++nextInstance);
      tabs.set([...tabs(), tab]);
    }
    active.set(tab.instance);
    reveal(focus);
    if (targetScope.kind === 'root' && !wasShown) fullscreen.set(true);
    return tab;
  };

  const open = (
    sessionId: string,
    identity: string,
    build: (instance: number) => ResourceTab,
    focus?: boolean,
  ) => openInScope({ kind: 'session', sessionId }, identity, build, focus);

  const resolveScopeForStage = (
    requested: string | null | undefined,
    allowRoot: boolean,
  ): StageScope | null => {
    if (requested !== undefined && requested !== null && requested !== '') {
      return admits(requested) ? { kind: 'session', sessionId: requested } : null;
    }
    const current = scope();
    if (current?.kind === 'session' && admits(current.sessionId)) return current;
    const available = options.sessions()[0] ?? null;
    if (available && admits(available)) return { kind: 'session', sessionId: available };
    return allowRoot && admitsRoot() ? { kind: 'root' } : null;
  };

  const openPluginStageInScope = (
    contribution: UiContributionRef,
    targetScope: StageScope,
    stageOptions?: StageOpenOptions & { focus?: boolean },
  ): boolean => {
    if (contribution.declaration.kind !== 'stage') return false;
    if (!admitsScope(targetScope)) return false;
    if (deferSelectionLeave(() => openPluginStageInScope(contribution, targetScope, stageOptions)))
      return true;
    const workspaceOwned = isWorkspaceStageContribution(contribution);
    if (workspaceOwned) {
      if (targetScope.kind !== 'session') return false;
      const targetSession = targetScope.sessionId;
      if (workspaceToolsHidden(targetSession)) return false;
      if (contribution.id === 'terminals') {
        inventory({ sessionId: targetSession, kind: 'terminals' });
        return true;
      }
      if (contribution.id === 'agent-terminals') {
        inventory({ sessionId: targetSession, kind: 'agent-terminals' });
        return true;
      }
      if (contribution.id === 'changes') {
        openChanges({ sessionId: targetSession });
        return true;
      }
      if (contribution.id === 'files') {
        openFiles({ sessionId: targetSession });
        return true;
      }
    }
    const singleton = Boolean(contribution.declaration.singleton);
    const tabKey = singleton ? contribution.id : (stageOptions?.tabKey ?? contribution.id);
    const identity = JSON.stringify(['stage', contribution.instance.path, contribution.id, tabKey]);
    const defaultMeta: StageTabMeta = {
      title: resolveUiText(contribution.declaration.title, options.runtime?.locale()),
      ...(contribution.declaration.icon ? { icon: contribution.declaration.icon } : {}),
    };
    const tabSessionId = targetScope.kind === 'session' ? targetScope.sessionId : null;
    let created = false;
    const tab = openInScope(
      targetScope,
      identity,
      (instance) => {
        created = true;
        return {
          kind: 'stage',
          instance,
          identity,
          sessionId: tabSessionId,
          title: defaultMeta.title,
          contribution,
          tabKey,
          params: signal<unknown>(stageOptions?.params),
          meta: signal<StageTabMeta>(defaultMeta),
          activeContext: signal<StageActiveContext | null>(null),
        };
      },
      stageOptions?.focus,
    );
    if (!created && tab?.kind === 'stage') {
      if (tab.contribution !== contribution) {
        tabs.set(
          tabs().map((candidate) => (candidate === tab ? { ...tab, contribution } : candidate)),
        );
      }
      if (stageOptions?.params !== undefined) {
        tab.params.set(stageOptions.params);
      }
    }
    if (!tab) return false;
    recordStep({
      kind: 'stage',
      route: {
        target: { path: [...contribution.instance.path], id: contribution.id },
        tabKey,
        params: stageOptions?.params,
      },
    });
    return true;
  };

  const openPluginStage = (
    contribution: UiContributionRef,
    stageOptions?: StageOpenOptions & { focus?: boolean },
  ): boolean => {
    if (contribution.declaration.kind !== 'stage') return false;
    const workspaceOwned = isWorkspaceStageContribution(contribution);
    const targetScope = resolveScopeForStage(stageOptions?.sessionId, !workspaceOwned);
    if (!targetScope) return false;
    return openPluginStageInScope(contribution, targetScope, stageOptions);
  };

  const openStageRouteInScope = (route: StageRoute, targetScope: StageScope): boolean => {
    const rt = options.runtime;
    if (!rt) return false;
    const match = rt
      .stages()
      .find(
        (item) =>
          item.id === route.target.id &&
          item.instance.path.length === route.target.path.length &&
          item.instance.path.every((seg, idx) => seg === route.target.path[idx]),
      );
    if (!match) return false;
    return openPluginStageInScope(match, targetScope, {
      tabKey: route.tabKey,
      params: route.params,
      sessionId: targetScope.kind === 'session' ? targetScope.sessionId : null,
    });
  };

  const openStageRoute = (route: StageRoute, sessionId?: string | null): boolean => {
    const rt = options.runtime;
    if (!rt) return false;
    const match = rt
      .stages()
      .find(
        (item) =>
          item.id === route.target.id &&
          item.instance.path.length === route.target.path.length &&
          item.instance.path.every((seg, idx) => seg === route.target.path[idx]),
      );
    if (!match) return false;
    return openPluginStage(match, { tabKey: route.tabKey, params: route.params, sessionId });
  };

  const openStageUriInScope = (uri: string, targetScope: StageScope): boolean => {
    const rt = options.runtime;
    if (!rt) return false;
    const parsed = parseStageUriTarget(uri);
    if (!parsed) return false;
    const contribution = rt.stageForScheme(parsed.scheme);
    if (!contribution || contribution.declaration.kind !== 'stage') return false;
    const tabKey = contribution.declaration.singleton ? contribution.id : parsed.uri;
    return openPluginStageInScope(contribution, targetScope, {
      tabKey,
      params: { uri: parsed.uri },
      sessionId: targetScope.kind === 'session' ? targetScope.sessionId : null,
    });
  };

  const openStageUri = (uri: string, sessionId?: string | null): boolean => {
    const rt = options.runtime;
    if (!rt) return false;
    const parsed = parseStageUriTarget(uri);
    if (!parsed) return false;
    const contribution = rt.stageForScheme(parsed.scheme);
    if (!contribution || contribution.declaration.kind !== 'stage') return false;
    const tabKey = contribution.declaration.singleton ? contribution.id : parsed.uri;
    return openPluginStage(contribution, { tabKey, params: { uri: parsed.uri }, sessionId });
  };

  const openFileRaw = (
    target: WorkspaceFileTarget,
    restoreFocus?: () => boolean,
    displaySession = target.sessionId,
    focus = true,
  ) => {
    if (!admits(displaySession)) return;
    pendingPreview = null;
    const identity = JSON.stringify(['file', target.sessionId, filePathKey(target.path)]);
    if (
      (session() !== displaySession || activeTab()?.identity !== identity) &&
      deferSelectionLeave(() => openFileRaw(target, restoreFocus, displaySession, focus))
    )
      return;
    const stampedAnchor: WorkspaceFileAnchor | undefined = target.anchor
      ? { ...target.anchor, nonce: ++anchorNonce }
      : undefined;
    const enriched: WorkspaceFileTarget = stampedAnchor
      ? { ...target, anchor: stampedAnchor }
      : target;
    const tab = open(
      displaySession,
      identity,
      (instance) => ({
        kind: 'file',
        instance,
        identity,
        sessionId: displaySession,
        title: target.title,
        model: createCurrentFile(host, enriched),
      }),
      focus,
    );
    if (tab?.kind === 'file' && stampedAnchor) {
      tab.model.setAnchor?.(stampedAnchor);
    }
    recordStep({ kind: 'file', target: enriched, rawSource: true });
    if (restoreFocus) {
      const fallback = headerOpener(displaySession);
      opener = () => restoreFocus() || fallback();
    }
  };

  const openFile = (
    target: WorkspaceFileTarget,
    restoreFocus?: () => boolean,
    displaySession = target.sessionId,
    focus = true,
  ) => {
    if (!admits(displaySession)) return;
    pendingPreview = null;
    if (!target.anchor && !isKnownDirectoryPath(target.path) && isRasterImagePath(target.title)) {
      openLocalImageFile(target, restoreFocus, displaySession, focus);
      return;
    }
    // Dispatch workspace files to any registered Stage claiming their file extension
    // unless an explicit line anchor jump was requested for code review or the session
    // hides workspace tools (so Baka .md deliverables/attachments open in the raw file
    // viewer instead of falling into Notes' workspace-file flow).
    const stageForExt = shouldDispatchFileToExtensionStage(
      Boolean(target.anchor),
      displaySession,
      workspaceToolsHidden,
    )
      ? options.runtime?.stageForExtension?.(target.title)
      : undefined;
    if (stageForExt) {
      const tabKey = 'file-stage:' + target.sessionId + ':' + filePathKey(target.path);
      if (
        openPluginStage(stageForExt, {
          tabKey,
          params: { kind: 'file', fileTarget: target },
          sessionId: displaySession,
          focus,
        })
      ) {
        if (restoreFocus) {
          const fallback = headerOpener(displaySession);
          opener = () => restoreFocus() || fallback();
        }
        return;
      }
    }
    openFileRaw(target, restoreFocus, displaySession, focus);
  };

  const openDiff = (target: CurrentDiffTarget, restoreFocus?: () => boolean) => {
    if (!admits(target.sessionId)) return;
    if (deferSelectionLeave(() => openDiff(target, restoreFocus))) return;
    const stampedAnchor = target.anchor ? { ...target.anchor, nonce: ++anchorNonce } : undefined;
    const enriched: CurrentDiffTarget = stampedAnchor
      ? { ...target, anchor: stampedAnchor }
      : target;
    const identity = `diff:${currentDiffTargetKey(enriched)}`;
    const tab = open(target.sessionId, identity, (instance) => ({
      kind: 'diff',
      instance,
      identity,
      sessionId: target.sessionId,
      title: `${target.title} (${tr('Review')})`,
      model: createCurrentDiff(host, enriched),
    }));
    if (tab?.kind === 'diff' && stampedAnchor) {
      tab.model.setAnchor?.(stampedAnchor);
    }
    recordStep({ kind: 'diff', target: enriched, identity });
    if (restoreFocus) {
      const fallback = headerOpener(target.sessionId);
      opener = () => restoreFocus() || fallback();
    }
  };

  const headerOpener = (sessionId: string) => {
    const original = headers.get(sessionId);
    return () => {
      if (
        !alive ||
        !options.sessions().includes(sessionId) ||
        !original ||
        headers.get(sessionId) !== original
      )
        return false;
      original.focus();
      return true;
    };
  };

  const openStandaloneImageViewer = (
    sessionId: string,
    image: GalleryImage,
    viewerOptions?: {
      resolveGallery?: () => BodyImageGallerySession | null;
      restoreFocus?: () => boolean;
      onDismiss?: () => void;
    },
  ): ImageViewerState | null => {
    if (!admits(sessionId)) return null;
    pendingPreview = null;
    closeImageViewer();
    const gallery = viewerOptions?.resolveGallery?.() ?? null;
    const selection = gallery ? signal(gallery.start) : undefined;
    let dismissed = false;
    let disposed = false;
    const dismissViewer = () => {
      if (dismissed) return;
      dismissed = true;
      viewerOptions?.onDismiss?.();
    };
    const disposeViewer = () => {
      dismissViewer();
      if (disposed) return;
      disposed = true;
      gallery?.release();
    };
    const state: ImageViewerState = {
      sessionId,
      image,
      gallery,
      start: gallery?.start,
      selection,
      dismiss: dismissViewer,
      dispose: disposeViewer,
      close() {
        if (!alive || imageViewer() !== state) return;
        dismissViewer();
        imageViewer.set(null);
        disposeViewer();
        viewerOptions?.restoreFocus?.();
      },
    };
    imageViewer.set(state);
    return state;
  };
  const openLocalImageFile = (
    target: WorkspaceFileTarget,
    restoreFocus?: () => boolean,
    displaySession = target.sessionId,
    focus = true,
  ) => {
    if (!admits(displaySession)) return;
    const actions = diskFileActions(host, platform.idiom, target.sessionId, target.path);
    const hasActions = Object.keys(actions).length > 0;
    const key = `local-image:${target.sessionId}:${filePathKey(target.path)}`;
    let viewerState: ImageViewerState | null = null;
    let viewerDismissed = false;
    let activeCancel: (() => void) | null = null;
    const cancelInFlight = () => {
      const cancel = activeCancel;
      activeCancel = null;
      cancel?.();
    };
    const image: GalleryImage = {
      id: key,
      title: target.title,
      ...(hasActions ? { actions } : {}),
      async resolve(signal?: GalleryImageResolveSignal) {
        cancelInFlight();
        let cancelled = Boolean(signal?.cancelled || viewerDismissed);
        let activeStream: Awaited<ReturnType<Host['readFile']>> | null = null;
        const cancelRead = () => {
          if (cancelled) return;
          cancelled = true;
          const stream = activeStream;
          activeStream = null;
          if (stream) void stream.close().catch(() => {});
        };
        activeCancel = cancelRead;
        signal?.onCancel(cancelRead);
        if (cancelled) return new Promise<ResolvedGalleryImage>(() => {});
        const stream = await host.readFile({
          sessionId: target.sessionId,
          path: target.path,
          imageOnly: true,
        });
        if (
          cancelled ||
          viewerDismissed ||
          !alive ||
          !viewerState ||
          imageViewer() !== viewerState
        ) {
          await stream.close().catch(() => {});
          return new Promise<ResolvedGalleryImage>(() => {});
        }
        activeStream = stream;
        let keepOpen = false;
        try {
          const captured = await stream.readFile();
          if (
            cancelled ||
            viewerDismissed ||
            !alive ||
            !viewerState ||
            imageViewer() !== viewerState
          ) {
            return new Promise<ResolvedGalleryImage>(() => {});
          }
          if (captured.kind === 'image') {
            keepOpen = true;
            activeStream = null;
            return {
              uri: captured.uri,
              ...(hasActions ? { actions } : {}),
              dispose: () => {
                void stream.close().catch(() => {});
              },
            };
          }
          if (
            captured.kind === 'binary' ||
            captured.kind === 'text' ||
            (captured.kind === 'unsupported' && captured.fileKind === 'directory')
          ) {
            if (alive && !viewerDismissed && viewerState && imageViewer() === viewerState) {
              closeImageViewer();
              openFileRaw(target, restoreFocus, displaySession, focus);
            }
            return new Promise<ResolvedGalleryImage>(() => {});
          }
          if (captured.kind === 'absent') throw new UiError('This file no longer exists.');
          if (captured.kind === 'changed')
            throw new UiError(
              'This file changed while it was being read. Refresh to capture it again.',
            );
          throw new UiError('This file is not a supported image.');
        } finally {
          if (activeCancel === cancelRead) activeCancel = null;
          if (activeStream === stream) activeStream = null;
          if (!keepOpen) await stream.close().catch(() => {});
        }
      },
    };
    viewerState = openStandaloneImageViewer(displaySession, image, {
      restoreFocus,
      onDismiss() {
        viewerDismissed = true;
        cancelInFlight();
      },
    });
  };
  const openResolvedFile = (
    target: WorkspaceResolvedFileTarget,
    restoreFocus?: () => boolean,
    focus = true,
  ) => {
    const sourceSessionId = target.sourceSessionId ?? target.sessionId;
    const anchor: WorkspaceFileAnchor | undefined =
      typeof target.line === 'number'
        ? {
            line: target.line,
            ...(typeof target.endLine === 'number' ? { endLine: target.endLine } : {}),
            ...(typeof target.column === 'number' ? { column: target.column } : {}),
          }
        : undefined;
    const title = isWorkspacePath(target.path)
      ? host.pathLabel(target.path)
      : isExternalFilePath(target.path)
        ? externalBasename(target.path.absolute)
        : target.title || tr('Attachment');
    openFileRaw(
      {
        sessionId: sourceSessionId,
        path: target.path,
        parent: isWorkspacePath(target.path) ? parentPathOf(target.path) : null,
        title,
        ...(anchor ? { anchor } : {}),
      },
      restoreFocus,
      target.sessionId,
      focus,
    );
  };
  const openImage = (image: ImagePreview, _focus = true) => {
    openStandaloneImageViewer(
      image.source.read.sessionId,
      {
        uri: image.uri,
        width: image.width,
        height: image.height,
        title: image.title?.trim() || tr('Original image'),
      },
      {
        resolveGallery: image.resolveGallery,
        restoreFocus: image.restoreFocus,
      },
    );
  };
  const openAttachment = (attachment: WorkspaceAttachmentPreview, focus = true) => {
    if (!admits(attachment.sessionId)) return;
    openFile(
      {
        sessionId: attachment.sessionId,
        path: { attachment: attachment.source },
        parent: null,
        title: attachment.name,
      },
      attachment.restoreFocus,
      attachment.sessionId,
      focus,
    );
  };
  const openMedia = (media: MediaPreview, focus: boolean): boolean => {
    if (!admits(media.sessionId)) return false;
    if (deferSelectionLeave(() => openMedia(media, focus))) return true;
    const identity = JSON.stringify(['media', media.sessionId, media.source]);
    open(
      media.sessionId,
      identity,
      (instance) => ({
        kind: 'media',
        instance,
        identity,
        sessionId: media.sessionId,
        title: media.name,
        media,
      }),
      focus,
    );
    const fallback = headerOpener(media.sessionId);
    opener = () => fallback();
    return true;
  };
  const unregisterMediaOpener = registerMediaOpener(openMedia);
  const openLink = async (
    sessionId: string,
    target: string,
    restoreFocus: () => boolean,
    sourceSessionId = sessionId,
  ) => {
    if (!admits(sessionId)) return;
    if (openStageUri(target, sessionId)) {
      const fallback = headerOpener(sessionId);
      opener = () => restoreFocus() || fallback();
      return;
    }
    const request = { sessionId };
    pendingPreview = request;
    try {
      const link = await host.openLink(target, sourceSessionId);
      if (link && pendingPreview === request && admits(sessionId)) {
        if (link.kind === 'remote-image') {
          openStandaloneImageViewer(
            sessionId,
            {
              uri: link.uri,
              title: link.title || tr('Original image'),
              externalUrl: link.externalUrl,
              hostname: link.hostname,
            },
            { restoreFocus },
          );
          return;
        }
        if (link.kind === 'image') {
          openStandaloneImageViewer(
            sessionId,
            {
              uri: link.uri,
              title: tr('Original image'),
            },
            { restoreFocus },
          );
          return;
        }
        const anchor: WorkspaceFileAnchor | undefined =
          typeof link.line === 'number'
            ? {
                line: link.line,
                ...(typeof link.endLine === 'number' ? { endLine: link.endLine } : {}),
                ...(typeof link.column === 'number' ? { column: link.column } : {}),
              }
            : undefined;
        const title = isWorkspacePath(link.path)
          ? host.pathLabel(link.path)
          : isExternalFilePath(link.path)
            ? externalBasename(link.path.absolute)
            : link.title || tr('Attachment');
        openFile(
          {
            sessionId: sourceSessionId,
            path: link.path,
            parent: isWorkspacePath(link.path) ? parentPathOf(link.path) : null,
            title,
            ...(anchor ? { anchor } : {}),
          },
          restoreFocus,
          sessionId,
        );
      }
    } catch (reason) {
      if (pendingPreview === request && admits(sessionId))
        options.report(
          new UiError('Could not open link: {reason}', {
            reason: errorText(reason, 'The link could not be opened'),
          }),
        );
    } finally {
      if (pendingPreview === request) pendingPreview = null;
    }
  };

  const inventory = (target: { sessionId: string | null; kind: ResourceSection }) => {
    if (target.kind === 'terminals') {
      if (!canOpenTerminalFor(target.sessionId)) return;
    } else {
      if (target.sessionId === null && target.kind !== 'launchpad') return;
      if (target.kind !== 'launchpad' && workspaceToolsHidden(target.sessionId)) return;
    }
    const targetScope = scopeForSession(target.sessionId);
    if (!admitsScope(targetScope)) return;
    if (deferSelectionLeave(() => inventory(target))) return;
    adoptScope(targetScope);
    closeImageViewer();
    ensureSectionTab(target.kind);
    active.set(target.kind);
    if (target.kind === 'launchpad' || target.kind === 'files' || target.kind === 'changes') {
      recordStep({ kind: 'section', section: target.kind });
    }
    reveal();
    if (target.kind === 'terminals') {
      focusRequest.set(false);
      terminals.ensureShell();
    }
  };

  const applyNavStep = (targetScope: StageScope, step: NavStep) => {
    navigatingHistory = true;
    try {
      const sid = targetScope.kind === 'session' ? targetScope.sessionId : null;
      if (step.kind === 'section') {
        inventory({ sessionId: sid, kind: step.section });
      } else if (step.kind === 'file') {
        if (!sid) return;
        if (step.rawSource) openFileRaw(step.target, undefined, sid);
        else openFile(step.target, undefined, sid);
      } else if (step.kind === 'diff') {
        if (!sid) return;
        openDiff(step.target);
      } else if (step.kind === 'pr') {
        if (!sid) return;
        openPullRequest(step.target);
      } else if (step.kind === 'stage') {
        openStageRouteInScope(step.route, targetScope);
      }
    } finally {
      navigatingHistory = false;
    }
  };

  const canGoBack = computed(() => navIndex() > 0);
  const canGoForward = computed(() => navIndex() >= 0 && navIndex() + 1 < navStack().length);

  const goBack = () => {
    const current = scope();
    if (!current || !canGoBack()) return;
    if (deferSelectionLeave(goBack)) return;
    const nextIdx = navIndex() - 1;
    const step = navStack()[nextIdx];
    if (!step) return;
    navIndex.set(nextIdx);
    applyNavStep(current, step);
  };

  const goForward = () => {
    const current = scope();
    if (!current || !canGoForward()) return;
    if (deferSelectionLeave(goForward)) return;
    const nextIdx = navIndex() + 1;
    const step = navStack()[nextIdx];
    if (!step) return;
    navIndex.set(nextIdx);
    applyNavStep(current, step);
  };

  const hide = () => {
    pendingPreview = null;
    closeImageViewer();
    clearOverlays();
    fullscreen.set(false);
    shown.set(false);
    focusRequest.set(false);
    options.stagePanel?.()?.close();
  };

  const openOverlay = (
    render: (close: () => void) => JSX.Element,
    leave?: StageOverlayEntry['leave'],
  ): (() => void) => {
    const id = ++nextOverlayId;
    const dismiss = () => {
      overlays.set(overlays().filter((entry) => entry.id !== id));
    };
    overlays.set([...overlays(), { id, render: () => render(dismiss), leave }]);
    return dismiss;
  };

  const confirmDiscard = (question: SelectionQuestion, title: string, text: string) => {
    const pending = overlays().find((entry) => entry.leave?.question === question)?.leave;
    if (pending) return pending.text === text ? pending.decision : false;
    let finish!: (discard: boolean) => void;
    const decision = new Promise<boolean>((resolve) => {
      finish = resolve;
    });
    const cancel = () => finish(false);
    const dismiss = openOverlay(
      () => {
        cleanup(cancel);
        return selectionLeaveDialog(title, text, finish);
      },
      { question, text, decision, cancel },
    );
    void decision.then(dismiss);
    return decision;
  };

  const confirmLeaveSession = async (id: string, current: () => boolean = () => true) => {
    if (!alive || !current()) return false;
    const files = () => (session() === id ? tabs() : (parked.get(id) ?? []));
    for (const tab of files()) {
      if (tab.kind !== 'file') continue;
      const question = tab.model.selectionQuestion;
      if (!question?.hasText()) continue;
      question.verification.set(null);
      const text = question.text();
      const discard = await confirmDiscard(question, tab.title, text);
      if (!alive || !current() || !discard || !files().includes(tab) || question.text() !== text)
        return false;
      question.text.set('');
    }
    const remaining = files();
    if (remaining.some((tab) => tab.kind === 'file' && tab.model.selectionQuestion?.hasText()))
      return false;
    for (const tab of remaining) {
      if (tab.kind === 'file') tab.model.selectionQuestion?.clearSelection();
    }
    return true;
  };

  const activeStageContext = (sessionId?: string): StageActiveContext | null => {
    if (!shown()) return null;
    const current = activeTab();
    if (current?.kind !== 'stage') return null;
    if (sessionId !== undefined && current.sessionId !== sessionId) return null;
    return current.activeContext();
  };

  effect(() => {
    const rt = options.runtime;
    if (!rt) return;
    cleanup(
      rt.handleStages((contribution, stageOptions) => openPluginStage(contribution, stageOptions)),
    );
  });

  const pickFallbackActive = () => {
    const last = tabs().at(-1);
    if (last) return last.instance;
    const secs = openSections();
    if (secs.length > 0) return secs.at(-1)!;
    return null;
  };

  const closeTab = async (target: { sessionId: string | null; instance: number }) => {
    const targetScope = scopeForSession(target.sessionId);
    if (!admitsScope(targetScope) || !sameScope(scope(), targetScope)) return;
    const tab = tabs().find((tab) => tab.instance === target.instance);
    if (!tab) return;
    if (tab.kind === 'file' && tab.model.selectionQuestion?.hasText()) {
      if (active() !== tab.instance && deferSelectionLeave(() => void closeTab(target))) return;
      active.set(tab.instance);
      tab.model.selectionQuestion.leave(() => void closeTab(target));
      return;
    }
    if (tab.kind === 'file' && (tab.model.dirty() || tab.model.saving())) {
      const saved = await tab.model.save();
      if (!tabs().includes(tab)) return;
      if (!saved || tab.model.dirty()) {
        if (active() !== tab.instance && !activeSelectionQuestion()?.hasText())
          active.set(tab.instance);
        return;
      }
      if (tab.model.selectionQuestion?.hasText()) return void closeTab(target);
    }
    if (imageViewer()?.tab === tab) closeImageViewer();
    dispose(tab);
    tabs.set(tabs().filter((candidate) => candidate !== tab));
    if (active() === tab.instance) {
      const fallback = pickFallbackActive();
      if (fallback !== null) {
        active.set(fallback);
        focusRequest.set(true);
      } else {
        hide();
        opener?.();
      }
    }
  };

  const removeSection = (section: StageSectionTab) => {
    const wasActive = active() === section;
    openSections.set(openSections().filter((s) => s !== section));
    if (section === 'agent-terminals') terminals.clearAgent();
    if (!wasActive) return;
    const fallback = pickFallbackActive();
    if (fallback !== null) {
      active.set(fallback);
      focusRequest.set(true);
    } else {
      active.set('launchpad');
      hide();
      opener?.();
    }
  };
  const closeSection = (target: { sessionId: string | null; section: StageSectionTab }) => {
    const owner = scopeForSession(target.sessionId);
    if (
      !admitsScope(owner) ||
      !sameScope(scope(), owner) ||
      !openSections().includes(target.section)
    )
      return;
    if (target.section === 'terminals') {
      const terminalSession = terminalBackingFor(target.sessionId);
      if (terminalSession !== null) terminals.requestCloseAll(terminalSession);
      else removeSection('terminals');
    } else removeSection(target.section);
  };

  const reorderSection = (target: {
    sessionId: string | null;
    section: StageSectionTab;
    targetIndex: number;
  }) => {
    const targetScope = scopeForSession(target.sessionId);
    if (!admitsScope(targetScope) || !sameScope(scope(), targetScope)) return;
    const current = openSections();
    const from = current.indexOf(target.section);
    if (from < 0) return;
    openSections.set(moveArrayItem(current, from, target.targetIndex));
  };

  const reorderTab = (target: {
    sessionId: string | null;
    instance: number;
    targetIndex: number;
  }) => {
    const targetScope = scopeForSession(target.sessionId);
    if (!admitsScope(targetScope) || !sameScope(scope(), targetScope)) return;
    const all = tabs();
    const from = all.findIndex((t) => t.instance === target.instance);
    if (from >= 0) tabs.set(moveArrayItem(all, from, target.targetIndex));
  };

  const close = (target: { sessionId: string | null; instance: number }) => {
    const targetScope = scopeForSession(target.sessionId);
    if (
      !admitsScope(targetScope) ||
      !sameScope(scope(), targetScope) ||
      target.instance !== instance()
    )
      return;
    if (deferSelectionLeave(() => close(target))) return;
    hide();
    options.onToggle?.(false);
    opener?.();
  };

  const closeActive = (target: { sessionId: string | null; instance: number }) => {
    const targetScope = scopeForSession(target.sessionId);
    if (
      !admitsScope(targetScope) ||
      !sameScope(scope(), targetScope) ||
      target.instance !== instance()
    )
      return;
    const current = active();
    if (typeof current === 'number') {
      const tab = tabs().find((candidate) => candidate.instance === current);
      if (tab) {
        void closeTab({ sessionId: tab.sessionId, instance: tab.instance });
        return;
      }
    } else if (current === 'terminals' && openSections().includes('terminals')) {
      if (terminals.shells().length > 0 || terminals.starting()) {
        terminals.requestClosePane();
        return;
      }
      removeSection('terminals');
      return;
    } else if (openSections().includes(current)) {
      closeSection({ sessionId: target.sessionId, section: current });
      return;
    }
    close(target);
  };

  const openLaunchpad = (target: { sessionId: string | null }) => {
    const targetScope = scopeForSession(target.sessionId);
    if (admitsScope(targetScope)) {
      inventory({ sessionId: target.sessionId, kind: 'launchpad' });
      opener = target.sessionId !== null ? headerOpener(target.sessionId) : undefined;
      focusRequest.set(true);
    }
  };

  const toggleStage = (target: { sessionId: string }) => {
    if (!admits(target.sessionId)) return;
    if (deferSelectionLeave(() => toggleStage(target))) return;
    if (shown() && (session() === target.sessionId || scope()?.kind === 'root')) {
      hide();
      options.onToggle?.(false);
      opener?.();
      return;
    }
    adopt(target.sessionId);
    if (openSections().length === 0 && tabs().length === 0) {
      ensureSectionTab('launchpad');
      active.set('launchpad');
    }
    opener = headerOpener(target.sessionId);
    reveal();
    options.onToggle?.(true);
  };

  const filesOpen = (sessionId: string) =>
    shown() &&
    !options.stagePanel?.()?.hidden() &&
    sameScope(scope(), scopeForSession(sessionId)) &&
    active() === 'files';

  const openFiles = (target: { sessionId: string }) => {
    if (admits(target.sessionId) && !workspaceToolsHidden(target.sessionId)) {
      inventory({ ...target, kind: 'files' });
      opener = headerOpener(target.sessionId);
      focusRequest.set(true);
    }
  };

  const toggleFiles = (target: { sessionId: string }) => {
    if (!admits(target.sessionId) || workspaceToolsHidden(target.sessionId)) return;
    if (filesOpen(target.sessionId)) {
      hide();
      options.onToggle?.(false);
      opener?.();
      return;
    }
    openFiles(target);
  };

  const openChanges = (target: { sessionId: string; worktreePath?: string | null }) => {
    if (admits(target.sessionId) && !workspaceToolsHidden(target.sessionId)) {
      if (target.worktreePath !== undefined) {
        reviewStore.setActiveWorktree(target.sessionId, target.worktreePath);
      }
      inventory({ sessionId: target.sessionId, kind: 'changes' });
      opener = headerOpener(target.sessionId);
      focusRequest.set(true);
    }
  };

  const navigateToLocation = (sessionId: string, loc: AgentCodeLocation) => {
    openFile({
      sessionId,
      path: loc.path,
      parent: parentPathOf(loc.path),
      title: host.pathLabel(loc.path),
      anchor: {
        line: loc.range.start.line,
        endLine: loc.range.end.line,
        column: loc.range.start.column,
      },
    });
  };

  const jumpToNote = (note: ReviewNote) => {
    if (note.diffTarget) {
      openDiff({
        ...note.diffTarget,
        anchor: {
          side: note.side,
          line: note.startLine,
          endLine: note.endLine,
        },
      });
    } else if (note.area) {
      openDiff({
        sessionId: note.sessionId,
        area: note.area,
        path: note.path,
        title: note.pathLabel,
        anchor: {
          side: note.side,
          line: note.startLine,
          endLine: note.endLine,
        },
      });
    } else {
      openFile({
        sessionId: note.sessionId,
        path: note.path,
        parent: parentPathOf(note.path),
        title: note.pathLabel,
        anchor: {
          line: note.startLine,
          endLine: note.endLine,
        },
      });
    }
  };

  const canPrompt = () => (options.canPrompt ? options.canPrompt() : Boolean(options.prompt));

  const deliverPrompt = (
    sessionId: string,
    payload: string | { text?: string; quotes?: QuoteRef[]; files?: readonly StagePromptFile[] },
    mode: 'insert' | 'send',
  ): boolean => {
    if (!options.prompt || !admits(sessionId) || session() !== sessionId) return false;
    return options.prompt(
      sessionId,
      typeof payload === 'string' ? { text: payload, mode } : { ...payload, mode },
    );
  };

  const runDefinitionLookup = async (
    sessionId: string,
    path: WorkspacePath,
    position: { line: number; column: number },
    symbol?: string,
  ) => {
    reviewStore.setStatusMessage(
      sessionId,
      symbol ? tr('Looking up {symbol}…', { symbol }) : tr('Looking up symbol…'),
    );
    try {
      const res: AgentCodeDefinitionResult = await host.query('agent', 'codeDefinition', {
        sessionId,
        path,
        position,
        ...(symbol ? { symbol } : {}),
      });
      if (!res.symbol) {
        reviewStore.setStatusMessage(sessionId, tr('No symbol found at cursor.'));
        return;
      }
      if (res.locations.length === 0) {
        reviewStore.setStatusMessage(
          sessionId,
          tr('No definition found for {symbol}.', { symbol: res.symbol }),
        );
        return;
      }
      reviewStore.setStatusMessage(sessionId, '');
      if (res.locations.length === 1) {
        navigateToLocation(sessionId, res.locations[0]);
      } else {
        reviewStore.setSymbolBatch(sessionId, {
          kind: 'definitions',
          symbol: res.symbol,
          backend: res.backend,
          locations: res.locations,
          truncated: false,
          activeIndex: 0,
        });
        navigateToLocation(sessionId, res.locations[0]);
      }
    } catch (reason) {
      reviewStore.setStatusMessage(sessionId, '');
      options.report(reason);
    }
  };

  const runReferencesLookup = async (
    sessionId: string,
    path: WorkspacePath,
    position: { line: number; column: number },
    symbol?: string,
  ) => {
    reviewStore.setStatusMessage(
      sessionId,
      symbol ? tr('Looking up {symbol}…', { symbol }) : tr('Looking up symbol…'),
    );
    try {
      const res: AgentCodeReferencesResult = await host.query('agent', 'codeReferences', {
        sessionId,
        path,
        position,
        ...(symbol ? { symbol } : {}),
        includeDeclaration: true,
      });
      if (!res.symbol) {
        reviewStore.setStatusMessage(sessionId, tr('No symbol found at cursor.'));
        return;
      }
      if (res.locations.length === 0) {
        reviewStore.setStatusMessage(
          sessionId,
          tr('No references found for {symbol}.', { symbol: res.symbol }),
        );
        return;
      }
      reviewStore.setStatusMessage(sessionId, '');
      reviewStore.setSymbolBatch(sessionId, {
        kind: 'references',
        symbol: res.symbol,
        backend: res.backend,
        locations: res.locations,
        truncated: res.truncated,
        activeIndex: -1,
      });
    } catch (reason) {
      reviewStore.setStatusMessage(sessionId, '');
      options.report(reason);
    }
  };

  const fileNavigation = (
    target: WorkspaceFileTarget,
    displaySession = target.sessionId,
  ): FileCodeNavigation | undefined => {
    if (!isWorkspacePath(target.path)) return undefined;
    const workspacePath = target.path;
    return {
      store: reviewStore,
      get canPrompt() {
        return canPrompt();
      },
      deliverPrompt: (text, mode) => deliverPrompt(displaySession, text, mode),
      async checkDefinition(position) {
        try {
          return await host.query('agent', 'codeDefinition', {
            sessionId: target.sessionId,
            path: workspacePath,
            position,
            hoverOnly: true,
          });
        } catch {
          return null;
        }
      },
      goToDefinition: (position) => runDefinitionLookup(target.sessionId, workspacePath, position),
      findReferences: (position) => runReferencesLookup(target.sessionId, workspacePath, position),
      async hover(position): Promise<AgentCodeHoverResult | null> {
        try {
          return await host.query('agent', 'codeHover', {
            sessionId: target.sessionId,
            path: workspacePath,
            position,
          });
        } catch {
          return null;
        }
      },
    };
  };

  const diffReview = (target: CurrentDiffTarget): DiffReviewBridge => ({
    store: reviewStore,
    get canPrompt() {
      return canPrompt();
    },
    deliverPrompt: (text, mode) => deliverPrompt(target.sessionId, text, mode),
    openDiff: (next) => openDiff(next),
    async replyPrThread(repo, prNumber, threadId, body) {
      try {
        const { reply } = await host.control('githubReplyComment', {
          sessionId: target.sessionId,
          repo,
          number: prNumber,
          commentId: threadId,
          body,
        });
        const result = settingsValue(reply) as GitHubReplyCommentResult;
        if (result.kind === 'replied') {
          reviewStore.appendPrThreadReply(
            target.sessionId,
            formatPrKey(repo, prNumber),
            threadId,
            result.comment,
          );
          return null;
        }
        return result.message;
      } catch (err) {
        return err instanceof Error ? err.message : tr('Failed to post GitHub reply.');
      }
    },
    // The file editor only addresses the session's default workspace.
    openFileAt: target.worktreePath
      ? undefined
      : (line) =>
          openFile({
            sessionId: target.sessionId,
            path: target.path,
            parent: parentPathOf(target.path),
            title: target.title,
            anchor: { line },
          }),
    lookupSymbol(kind, symbol, line) {
      if (kind === 'definition') {
        return runDefinitionLookup(target.sessionId, target.path, { line, column: 0 }, symbol);
      }
      return runReferencesLookup(target.sessionId, target.path, { line, column: 0 }, symbol);
    },
    openLocation(loc) {
      navigateToLocation(target.sessionId, loc);
    },
  });

  const openImageViewer = (
    target: { sessionId: string; instance: number; image: GalleryImage },
    restoreFocus: () => boolean,
  ) => {
    if (!admits(target.sessionId) || active() !== target.instance) return;
    const tab = tabs().find(
      (tab) => tab.instance === target.instance && tab.sessionId === target.sessionId,
    );
    if (!tab || tab.kind !== 'file') return;
    pendingPreview = null;
    closeImageViewer();
    const state: ImageViewerState = {
      sessionId: tab.sessionId,
      tab,
      image: target.image,
      dismiss() {},
      dispose() {},
      close() {
        if (!alive || imageViewer() !== state || session() !== tab.sessionId) return;
        imageViewer.set(null);
        if (!restoreFocus()) focusRequest.set(true);
      },
    };
    imageViewer.set(state);
  };

  const terminalSessions = () => {
    const mounted = options.sessions();
    const baka = options.bakaSession?.();
    return baka && !mounted.includes(baka) ? [...mounted, baka] : mounted;
  };

  const terminals = createTerminals(host, {
    sessionId: terminalBackingSession,
    sessions: terminalSessions,
    active: () => {
      const section = active();
      if (!shown()) return null;
      if (section === 'terminals') return terminalSectionAllowed() ? 'terminals' : null;
      if (section === 'agent-terminals')
        return !workspaceToolsHidden(session()) ? 'agent-terminals' : null;
      return null;
    },
    keepAlive: () => shown() && openSections().includes('terminals') && terminalSectionAllowed(),
    humanOnly: humanOnlyTerminal,
    empty: (id) => {
      if (terminalBackingSession() === id) removeSection('terminals');
    },
    report: options.report,
  });

  effect(() => {
    const currentScope = scope();
    const allowed = terminalSectionAllowed();
    const sections = openSections();
    if (!currentScope || allowed || !sections.includes('terminals')) return;
    untracked(() => removeSection('terminals'));
  });

  const encodeUtf8Base64 = (text: string): string => {
    const bytes = new TextEncoder().encode(text);
    let binary = '';
    for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]!);
    return btoa(binary);
  };

  const openTerminalFile = (
    sessionId: string,
    target: string,
    cwd: string,
    line?: number,
    column?: number,
  ) => {
    if (!admits(sessionId) || !canOpenWorkspaceResource(sessionId, options.hideWorkspaceTools))
      return;
    const resolved = resolveTerminalFileTarget(target, cwd, options.directory(sessionId));
    if (!resolved) return;
    const anchor: WorkspaceFileAnchor | undefined =
      typeof line === 'number' && line >= 1
        ? {
            line: line - 1,
            ...(typeof column === 'number' && column >= 1 ? { column: column - 1 } : {}),
          }
        : undefined;
    if (resolved.kind === 'workspace') {
      const path: WorkspacePath = { bytesBase64: encodeUtf8Base64(resolved.relativePath) };
      openFile({
        sessionId,
        path,
        parent: parentPathOf(path),
        title: host.pathLabel(path),
        ...(anchor ? { anchor } : {}),
      });
    } else {
      openFile({
        sessionId,
        path: { absolute: resolved.absolutePath },
        parent: null,
        title: externalBasename(resolved.absolutePath),
        ...(anchor ? { anchor } : {}),
      });
    }
  };

  const openShellInDir = (sessionId: string, cwd: string) => {
    if (!admits(sessionId) || !canOpenTerminalFor(sessionId)) return;
    inventory({ sessionId, kind: 'terminals' });
    void terminals.openShellInDir(cwd);
  };

  const toggleTerminal = (sessionId: string | null) => {
    const targetScope = scopeForSession(sessionId);
    if (!admitsScope(targetScope)) return;
    if (!canOpenTerminalFor(sessionId)) return;
    if (
      shown() &&
      !options.stagePanel?.()?.hidden() &&
      sameScope(scope(), targetScope) &&
      active() === 'terminals'
    ) {
      hide();
      options.onToggle?.(false);
      opener?.();
      return;
    }
    inventory({ sessionId, kind: 'terminals' });
    const cur = terminals.selected();
    if (cur && !cur.agentOwned()) cur.focusRequested.set(true);
  };
  const agentTerminals = computed(() => terminals.entries().toReversed());
  const showTerminal = (entry: ResourceUpdate) => {
    if (session() !== entry.sessionId || !admits(entry.sessionId)) return;
    focusRequest.set(false);
    terminals.open(entry);
  };
  const openAgentTerminal = async (
    target: { sessionId: string; ref: string },
    restoreFocus: () => boolean,
  ) => {
    if (!admits(target.sessionId)) return;
    const request = { sessionId: target.sessionId };
    pendingPreview = request;
    try {
      const entry = completed(await host.query('terminal', 'read', target));
      if (pendingPreview !== request || !admits(target.sessionId)) return;
      if (
        entry.initiator !== 'agent' ||
        entry.sessionId !== target.sessionId ||
        entry.result.ref !== target.ref
      )
        throw new UiError('Agent terminal is unavailable.');
      if (deferSelectionLeave(() => void openAgentTerminal(target, restoreFocus))) return;
      inventory({ sessionId: target.sessionId, kind: 'agent-terminals' });
      terminals.syncSession(target.sessionId);
      showTerminal(entry);
      const fallback = headerOpener(target.sessionId);
      opener = () => restoreFocus() || fallback();
    } catch (reason) {
      if (pendingPreview === request && admits(target.sessionId)) options.report(reason);
    } finally {
      if (pendingPreview === request) pendingPreview = null;
    }
  };
  const files = createWorkspaceFiles(host, {
    sessionId: session,
    active: () => shown() && active() === 'files',
    openFile,
  });
  effect(() => {
    const visible = shown() || root() !== undefined;
    const selected = active();
    const current = tabs();
    untracked(() =>
      current.forEach((tab) => {
        if (tab.kind === 'file') {
          if (visible && selected === tab.instance) tab.model.activate();
          else tab.model.suspend();
        }
      }),
    );
  });
  cleanup(() => {
    unregisterMediaOpener();
    alive = false;
    clearOverlays();
    closeImageViewer();
    tabs().forEach(dispose);
    for (const drafts of parked.values()) drafts.forEach(dispose);
  });
  return {
    shown,
    fullscreen,
    setFullscreen: (value: boolean) => {
      if (shown()) fullscreen.set(value);
      else fullscreen.set(false);
    },
    openSections,
    tabs,
    active,
    files,
    terminals,
    runningAgentTerminals: computed(() =>
      agentTerminals().filter((row) => terminalRunning(row.value())),
    ),
    finishedAgentTerminals: computed(() =>
      agentTerminals().filter((row) => !terminalRunning(row.value())),
    ),
    showTerminal,
    openAgentTerminal,
    directory: () => {
      const id = session();
      return id ? options.directory(id) : undefined;
    },
    inventory,
    toggleStage,
    openLaunchpad,
    openPullRequest,
    updateTabTitle,
    activeWorktree: (sid: string) => reviewStore.activeWorktree(sid),
    selectWorktree(target: { sessionId: string; worktreePath: string | null }) {
      reviewStore.setActiveWorktree(target.sessionId, target.worktreePath);
    },
    sources(sid: string): readonly WorkspaceSourceItem[] {
      if (session() !== sid) return [];
      return tabs()
        .filter((t): t is Exclude<ResourceTab, { kind: 'stage' }> => t.kind !== 'stage')
        .map((t) => ({
          id: String(t.instance),
          title:
            t.kind === 'pr' ? t.title : t.title.split(/[\\/]/).filter(Boolean).at(-1) || t.title,
          detail: t.title,
          kind: t.kind === 'media' ? 'file' : t.kind,
          select: () => select({ sessionId: sid, instance: t.instance }),
        }));
    },
    runtime: options.runtime ?? null,
    hideWorkspaceTools: workspaceToolsHidden,
    humanOnlyTerminal,
    canOpenHumanQuickTerminal,
    stageContributions: () => options.runtime?.stages() ?? [],
    openPluginStage,
    openPluginStageInScope,
    openStageRoute,
    openStageRouteInScope,
    openStageUri,
    openStageUriInScope,
    openOverlay,
    overlays,
    activeStageContext,
    filesOpen,
    openFiles,
    toggleFiles,
    openChanges,
    openFile,
    openFileRaw,
    openResolvedFile,
    openDiff,
    openImage,
    openAttachment,
    openMedia,
    openLink,
    openTerminalFile,
    openShellInDir,
    toggleTerminal,
    openImageViewer,
    imageViewer,
    select,
    reorderTab,
    reorderSection,
    blocked: () => !alive || options.blocked(),
    closeTab,
    closeSection,
    closeActive,
    hide,
    close,
    closePreview() {
      const question = activeSelectionQuestion();
      if (question?.editing() && question.cancelEditor) {
        question.cancelEditor();
        return;
      }
      if (scope()) close({ sessionId: session(), instance: instance() });
    },
    instance,
    scope,
    sessionId: session,
    activeTab,
    selectionConversation: () => {
      const question = activeSelectionQuestion();
      const sessionId = session();
      return shown() && sessionId && question?.accepted()
        ? { sessionId, dismiss: () => question.accepted.set(false) }
        : null;
    },
    confirmLeaveSession,
    canGoBack,
    canGoForward,
    goBack,
    goForward,
    reviewStore,
    canPrompt,
    selectionAskMode(id: string, tab: number): SelectionAskMode {
      if (
        !alive ||
        !shown() ||
        options.blocked() ||
        !canPrompt() ||
        session() !== id ||
        activeTab()?.instance !== tab ||
        !admits(id)
      )
        return 'unavailable';
      return options.selectionAskMode?.(id) ?? 'draft';
    },
    deliverPrompt,
    navigateToLocation,
    jumpToNote,
    fileNavigation,
    diffReview,
    pathLabel: (path: WorkspaceFileTarget['path']) =>
      isWorkspacePath(path)
        ? host.pathLabel(path)
        : isExternalFilePath(path)
          ? externalBasename(path.absolute)
          : tr('Attachment'),
    attach(node: ViewRef) {
      root.set(node);
      cleanup(() => {
        if (untracked(root) === node) root.set(undefined);
      });
    },
    root,
    focused: () => {
      const question = activeSelectionQuestion();
      return focused() || !!question?.editing() || !!question?.hasText();
    },
    setFocused: (value: boolean) => focused.set(value),
    focusRequest,
    focusHandled: () => focusRequest.set(false),
    attachOpener(sessionId: string, node: WorkspaceFocusTarget) {
      if (alive && options.sessions().includes(sessionId)) headers.set(sessionId, node);
    },
  };
}
/**
 * Build a silent, prefix-cache-safe per-turn stageContext wire payload for agent.send.
 * Recorded on that turn's MessageInput (never in system_prompt and never rendered as a visible
 * quote bubble), so both Conversations and Rooms stay aware of the active Stage document with
 * zero KV prefix invalidation and zero chat-stream noise.
 */
function truncateUtf8Bytes(raw: string | undefined, maxBytes: number): string | undefined {
  const trimmed = raw?.trim();
  if (!trimmed) return undefined;
  let bytes = 0;
  let end = 0;
  for (const ch of trimmed) {
    const cp = ch.codePointAt(0) ?? 0;
    const len = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
    if (bytes + len > maxBytes) break;
    bytes += len;
    end += ch.length;
  }
  const cut = trimmed.slice(0, end).trimEnd();
  return cut || undefined;
}

export function buildStageContextPayload(ctx: StageActiveContext | null | undefined):
  | {
      kind: string;
      title: string;
      uri?: string;
      scope?: string;
      revision?: string;
      selection?: string;
    }
  | undefined {
  if (!ctx) return undefined;
  const kind = truncateUtf8Bytes(ctx.kind, 64);
  const title = truncateUtf8Bytes(ctx.title, 256);
  if (!kind || !title) return undefined;
  const uri = truncateUtf8Bytes(ctx.uri, 512);
  const scope = truncateUtf8Bytes(ctx.scope, 64);
  const revision =
    ctx.revision !== undefined ? truncateUtf8Bytes(String(ctx.revision), 128) : undefined;
  const selection = truncateUtf8Bytes(ctx.selection, 2000);
  return {
    kind,
    title,
    ...(uri ? { uri } : {}),
    ...(scope ? { scope } : {}),
    ...(revision ? { revision } : {}),
    ...(selection ? { selection } : {}),
  };
}

export type Resources = ReturnType<typeof createResources>;
