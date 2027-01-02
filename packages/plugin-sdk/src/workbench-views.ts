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

import type {
  AgentSession,
  AgentSessionKind,
  AgentWorkspaceSelection,
  HistoryRowAddress,
  InstanceId,
  ModelSelection,
  QuoteRef,
} from './generated/runtime.js';
import type { AgentWatchDesktopOverlayOutput_DesktopTarget } from './generated/methods.js';
import { defineUiViewContract } from './workbench.js';
import type { ComposerViewInput } from './composer-view.js';
import type { SelectionConversation } from './workspace-view.js';

export type * from './composer-view.js';
export * from './workspace-view.js';

export interface RoomAgentPicker {
  excluded: ReadonlySet<string>;
  limit: number;
  current(): boolean;
}

export interface RoomDirectory {
  rootId(): string;
  roots(): readonly {
    rootId: string;
    name: string;
    connected: boolean;
    endpoints: readonly string[];
  }[];
  searchAgents(rootId: string, query: string, picker?: RoomAgentPicker): Promise<AgentSession[]>;
  mentionWindow(rootId: string): Promise<{
    recent: readonly AgentSession[];
    mounted: Iterable<AgentSession>;
  }>;
  sessionMetadata(
    rootId: string,
    sessionIds: string[],
  ): Promise<
    {
      id: string;
      kind: 'agent' | 'room';
      title: string;
      workspacePath?: string | null;
      parentSessionId?: string | null;
      ancestorIds: string[];
      archived: boolean;
    }[]
  >;
  openAgent(rootId: string, sessionId: string): Promise<boolean>;
  bakaSessionId?(rootId: string): string | null;
  openBaka?(rootId: string): Promise<string | null>;
}

export interface RecallAnchor {
  messageId: string;
  position: HistoryRowAddress;
  through: number;
  query?: string;
  terms?: readonly string[];
}

/** Routing and presentation operations owned by the selected workbench root. */
export interface ConversationShell {
  roomDirectory?: RoomDirectory;
  takeRecallAnchor?(sessionId: string): RecallAnchor | undefined;
  sessionId(): string | null;
  visible(): boolean;
  /** Pane visibility when the workbench can cover it without leaving the route. */
  paneVisible?(): boolean;
  blocked(): boolean;
  connectionLost(): boolean;
  openSession(sessionId: string | null): Promise<boolean>;
  openSettings(model?: ModelSelection, page?: string): void;
  sidebarShown(): boolean;
  /** Drives the collapsed sidebar's hover-peek, where the shell floats one on the desktop. */
  sidebarHover?(entered: boolean, unmounted?: boolean): void;
  /** Whether the Room is the active, visible, foreground surface in this shell. */
  roomViewing?(sessionId: string): boolean;
  sidebarDocked(): boolean;
  previewDocked(): boolean;
  showSidebar(): void;
  hideSidebar(): void;
  dismissRoute(): boolean;
  /** Opens a conversation in another pane beside this one, where the shell has them. */
  openBeside?(sessionId: string): void;
  openInMain?(sessionId: string): void;
  /** The conversations open in panes beside this one, left to right. */
  besideSessionIds?(): readonly string[];
  /** Present on a pane the shell opened beside another: closes that pane. */
  closePane?(): void;
  /** Opens the card where a side question is asked, beside this conversation. */
  askBeside?(request: SideQuestionRequest): void;
  /**
   * Opens the card of a side question that was asked before, beside `parent` (by default
   * this conversation), which is selected first. Resolves whether the card opened.
   */
  openSideQuestion?(sessionId: string, parent?: string): Promise<boolean>;
  /** The side question whose card is open beside this conversation. */
  sideQuestionId?(): string | null;
  /** Passages quoted by a not-yet-sent side question card open beside this conversation. */
  pendingSideQuotes?(): readonly QuoteRef[];
  /** Flushes any unsaved draft in whichever pane currently holds `sessionId`. */
  flushSessionDraft?(sessionId: string): Promise<boolean>;
  /** Closes or clears whichever pane still holds `sessionId` after Host deletion. */
  sessionRemoved?(sessionId: string): Promise<boolean>;
  /** Refreshes whichever pane currently holds `sessionId` after a committed metadata change. */
  sessionChanged?(sessionId: string): Promise<void>;
  /** Unified multi-computer fleet controller shared with docked and overlay sidebars. */
  fleet?: unknown;
}

/** A side question that is not asked yet. Its conversation is created when it is. */
export interface SideQuestionRequest {
  /** The passages it asks about. */
  readonly quotes: readonly QuoteRef[];
  /** Optional vertical page coordinate (px) where the side chat was triggered. */
  readonly anchorTop?: number;
  /** Creates the side question's conversation and returns its id. */
  ask(question: string): Promise<string>;
  /** Discards a side question that `ask` created after its card had closed. */
  discard(sessionId: string): Promise<void>;
}

/** Active workspace's sidebar visibility, toggle, and hover-peek controls for the global chrome bar. */
export interface SidebarControl {
  /** True when the sidebar is currently shown (docked or as a floating drawer). */
  shown(): boolean;
  /** Toggles the sidebar (docks/collapses when room allows, else toggles the floating drawer). */
  toggle(): void;
  /** Drives the collapsed sidebar's hover-peek, where the workspace floats one on the desktop. */
  hover?(entered: boolean, unmounted?: boolean): void;
}

export interface ConversationSessionHandle {
  title(): string | null;
  kind(sessionId: string): Promise<AgentSessionKind>;
  revealConversation?(): void;
  searchConversations?(): void;
  leave(current?: () => boolean): Promise<boolean>;
  newDiscovery?(): boolean;
  activeBakaSessionId?(): string | null;
  /** Finds or creates the Baka conversation and returns its id. */
  openBaka(): Promise<string>;
  /** Opens Automations inside this Root's surface, optionally filtered to one conversation. */
  openAutomations?(sessionFilter?: string | null): void;
  /** Closes Automations inside this Root's surface without changing the selected session. */
  closeAutomations?(): void;
  /** True while Automations is currently open inside this Root's surface. */
  automationsOpen?(): boolean;
  /** Opens a pending conversation draft for workspace inside this Root's surface. */
  openDraft?(workspace: AgentWorkspaceSelection, label?: string): Promise<void>;
  /** Starts a generic new conversation using this Root's default workspace rules. */
  newConversation?(options?: { fromDraft?: boolean }): Promise<void>;
  /** True while a pending conversation draft is open inside this Root's surface. */
  draftOpen?(): boolean;
  /** Sidebar controls for the global top chrome bar. */
  sidebar?: SidebarControl;
  /** Floating mini-conversation and composer overlaid when the workspace stage is fullscreen. */
  floatingComposer?(): unknown;
  /** Adds text to the end of the selected conversation's draft and focuses it. */
  appendToDraft?(text: string): boolean;
  /** Takes every reference to a conversation out of the selected conversation's draft. */
  removeSessionReference?(sessionId: string): void;
  /** Flushes any unsaved draft in this pane without leaving its current conversation. */
  flushDraft?(): Promise<boolean>;
  hasUnsavedDraft?(): boolean;
  /** Refreshes this pane if it currently displays `sessionId`. */
  refreshSession?(sessionId: string): Promise<void>;
}

export type QuickIcon =
  | 'app'
  | 'baka'
  | 'calculator'
  | 'camera'
  | 'clipboard'
  | 'file'
  | 'link'
  | 'mic'
  | 'note'
  | 'snippet'
  | 'symbol';

export interface QuickAction {
  icon?:
    | QuickIcon
    | 'folder'
    | 'copy'
    | 'edit'
    | 'minus'
    | 'refresh'
    | 'close'
    | 'stop'
    | 'trash'
    | 'settings'
    | 'command'
    | 'pin'
    | 'bot';
  startsGroup?: boolean;
  /** Styles the action with a destructive tone without requiring a confirmation prompt. */
  destructive?: boolean | undefined;
  /** Optional keymap binding shown in the actions menu and active when provided synchronously. */
  shortcut?: string | undefined;
  title: string;
  confirm?: string;
  run(): void;
}
/** A result the launcher ranks among every tool's results and draws itself. */
export interface QuickItem {
  /**
   * Additional actions for the selected item: either a static array (available immediately
   * for shortcuts and the menu) or an async resolver called when the menu opens.
   */
  readonly actions?: readonly QuickAction[] | (() => Promise<readonly QuickAction[]>) | undefined;
  /** Stable across runs when `remembered`, and unique within the tool. */
  readonly id: string;
  readonly title: string;
  readonly detail?: string | undefined;
  readonly badge?: string | undefined;
  /** Optional section header when rendered inside an entered tool scope. */
  readonly section?: string | undefined;
  /** Draws a native pin indicator on the row. */
  readonly pinned?: boolean | undefined;
  readonly icon: QuickIcon | 'maka';
  /** Replaces `icon` once it returns a picture. Read only for rows on screen, so it may load. */
  readonly image?: (() => string | undefined) | undefined;
  /** The kind of result, shown beside it. */
  readonly source: string;
  /** What Return does, named in the launcher's footer. Omit for non-actionable status rows. */
  readonly action?: string | undefined;
  /** How well it matches the query, lower being better. */
  readonly match: number;
  /** A fresh result to put ahead of usage-based recommendations, newest first. */
  readonly recommendedAt?: number | undefined;
  /** Counts its uses for ranking and recommendations; private results leave it unset. */
  readonly remembered?: boolean | undefined;
  /** Omit the submitted query from launcher input history. */
  readonly privateQuery?: boolean | undefined;
  run?(): void;
}

/** A tool's own line on the launcher's home page. */
export interface QuickEntry {
  /** Unique within the tool and stable across runs and languages: the user's shortcut and alias
   * for the entry are kept under it. */
  readonly id: string;
  readonly title: string;
  readonly icon: QuickIcon | 'maka';
  readonly image?: (() => string | undefined) | undefined;
  readonly detail?: string | undefined;
  readonly unread?: boolean | undefined;
  /** A fresh event (such as an unread message) to put ahead of usage-based recommendations, newest first. */
  readonly recommendedAt?: number | undefined;
  readonly trailing?: string | undefined;
  /** Searched; the first is shown beside the entry. */
  readonly keywords: readonly string[];
  /** Maximum ranked results shown while entered into this entry; defaults to the launcher limit. */
  readonly maxItems?: number | 'unlimited' | undefined;
  /** Optional placeholder shown while entered into this entry's scope. */
  readonly placeholder?: string | undefined;
  /** Allows `<alias|keyword> <query>` to enter this entry's scope even when `run` is set. */
  readonly scopeable?: boolean | undefined;
  /** Runs at once; without it, choosing the entry types the first keyword. */
  run?(): void;
}

/** An inline scope entered via `<trigger> <query>` without adding a home command row. */
export interface QuickInlineScope {
  /** Unique within the tool, passed back through `activeEntry()` and `enter()`. */
  readonly id: string;
  readonly title: string;
  readonly icon: QuickIcon | 'maka';
  /**
   * Explicit user-configured alias for this item. When set, it replaces `triggers` as
   * the sole scope trigger and outranks built-in plugin keywords.
   */
  readonly alias?: string | undefined;
  /**
   * Default trigger words used when `alias` is unset (such as preset aliases or un-aliased
   * single-word names). Ignored when `alias` is set.
   */
  readonly triggers?: readonly string[] | undefined;
}

/** A free-text fallback offered while a query is typed on the home screen. */
export interface QuickFallback {
  readonly id: string;
  readonly title: string;
  readonly icon?: QuickIcon | 'maka' | undefined;
  readonly detail?: string | undefined;
  /**
   * Where the fallback appears while a query is typed on the home screen.
   * Defaults to `'bar'`. Multiple `'row'` fallbacks appear together in registration order
   * under a dedicated fallback section after ranked search results.
   */
  readonly placement?: 'bar' | 'row' | undefined;
  /** Shortcut bound while a query is typed on the home screen; the first matching fallback wins. */
  readonly shortcut?: 'mod+enter' | undefined;
  run(query: string): void;
}

export interface QuickPreview {
  image?: string | undefined;
  text?: string | undefined;
  fields: readonly { label: string; value: string }[];
}

export interface QuickToolHandle {
  /** Opts the launcher input bar into voice dictation while this tool is active. */
  readonly dictation?: boolean | undefined;
  /** Free-text fallback actions offered while a query is typed on the home screen. */
  fallbacks?(query: string): readonly QuickFallback[];
  emptyMessage?(): string;
  /** Opts the entered tool into a two-column list and detail view. */
  preview?(itemId: string): QuickPreview | undefined;
  /** Optional inline scopes entered via `<trigger> <query>` (such as `{query}` Quicklinks). */
  scopes?(): readonly QuickInlineScope[];
  /** Results for the query; for a blank query, whatever could be recommended. */
  items(): readonly QuickItem[];
  entries(): readonly QuickEntry[];
}

export interface QuickPanelOptions {
  readonly params?: unknown;
}

export interface QuickOpenSessionOptions {
  /** Where to open the session. Defaults to `'launcher'`. */
  readonly target?: 'main' | 'launcher' | undefined;
  /** Optional message to send immediately once opened in the launcher. */
  readonly initialMessage?: string | undefined;
  /**
   * When `true` and `initialMessage` is provided, preserve any saved draft or slash command
   * by appending to the draft instead of sending immediately.
   */
  readonly preserveDraft?: boolean | undefined;
}

export type QuickBakaDraftInput =
  | { readonly kind: 'text'; readonly text: string }
  | { readonly kind: 'files'; readonly paths: readonly string[] }
  | {
      readonly kind: 'binary';
      readonly name: string;
      readonly mime: string;
      readonly data: Uint8Array;
    };

export interface QuickPanelInput {
  readonly params?: unknown;
  back(): void;
  close?(): void;
  enter(entryId: string, query?: string): void;
  openSession(sessionId: string, options?: QuickOpenSessionOptions): Promise<boolean>;
  /** Dismiss the launcher and open a Stage URI (for example `note://...`) in the main window. */
  openStageUri?(uri: string): Promise<boolean>;
}

export interface QuickToolInput {
  /** Opens launcher dictation, or this tool's settings if dictation is turned off. */
  startDictation(): Promise<void>;
  /**
   * Open the quick launcher window if it is currently closed, or clear any open
   * tool sub-surface back to the launcher home screen.
   */
  open(): void;
  /** Open this tool's contributed settings inside the launcher. */
  openSettings(): void;
  /** Open a panel contributed by the same instance. */
  openPanel(viewId: string, options?: QuickPanelOptions): boolean | Promise<boolean> | void;
  /** Open a conversation session in the launcher or the main window. */
  openSession(sessionId: string, options?: QuickOpenSessionOptions): Promise<boolean>;
  /**
   * Stage text, files, or binary attachments into Baka's composer draft and open
   * Baka in the launcher without auto-sending.
   */
  stageBakaDraft?(draft: QuickBakaDraftInput): Promise<boolean>;
  /** Dismiss the launcher and open a Stage URI (for example `note://...`) in the main window. */
  openStageUri(uri: string): Promise<boolean>;
  /** The conversation session currently active in the main window, if any. */
  currentSession(): string | null;
  /** Whether the quick launcher window is currently open. */
  visible(): boolean;
  /** The entry id currently entered within this tool, or null when not entered. */
  activeEntry(): string | null;
  openSystemPermissions(): void;
  enter(entryId: string, query: string): void;
  query(): string;
  /** Dismisses the launcher once a result has done its work. */
  close(): void;
  report(reason: unknown): void;
  attach(handle: QuickToolHandle): void;
}

export interface ConversationPreviewHandle {
  shown(): boolean;
  /** True when the underlying workspace stage is open, even while masked by Automations. */
  stageShown?(): boolean;
  confirmLeaveSession?(sessionId: string, current?: () => boolean): Promise<boolean>;
  selectionConversation?(): SelectionConversation | null;
  fullscreen?(): boolean;
  setFullscreen?(value: boolean): void;
  leaveAutomations?(beforeConfirm?: () => void): Promise<boolean>;
  workspaceState?(): 'loading' | 'ready' | 'unavailable';
  modalSuppressed(): boolean;
  hide?(): void;
  close(): void;
  focused(): boolean;
}

export interface ConversationNavigationInput<Element = unknown> {
  readonly shell: ConversationShell;
  /** Multi-computer fleet source owned by the workbench shell. */
  fleet?: unknown;
  /** Present while the navigation floats on hover over a collapsed sidebar: docks the sidebar. */
  pinSidebar?: (() => void) | undefined;
  /** Reserved generic type parameter kept for source compatibility with older callers. */
  readonly _element?: Element;
}

/** What a conversation drawn compactly, with its input on top, leaves to its host. */
export interface ConversationCompact {
  expand(): void;
  close(): void;
  /** Present on a side question's card. */
  side?: ConversationSideCard;
}

export interface ConversationSideCard {
  /** Puts a reference to this side question in the draft of the conversation it was asked from. */
  attach(reference: string): boolean;
  /** Takes references to this side question out of that draft again, as it is discarded. */
  detach(sessionId: string): void;
}

export interface ConversationSessionInput {
  readonly shell: ConversationShell;
  /** A split pane can stay allocated while its workspace is hidden. */
  active?(): boolean;
  /** Sent once the pane can send, in a conversation with no draft. */
  readonly firstMessage?: string | undefined;
  /** Passages that go with `firstMessage`. */
  readonly firstQuotes?: readonly QuoteRef[] | undefined;
  readonly compact?: ConversationCompact | undefined;
  attach(handle: ConversationSessionHandle): void;
}

export interface ConversationPreviewInput {
  readonly shell: ConversationShell;
  readonly surface: 'pane' | 'overlays';
  readonly docked: boolean;
  attach(handle: ConversationPreviewHandle): void;
}

export const composerViewContract = defineUiViewContract<ComposerViewInput>('maka.composer');

export const conversationNavigationView = defineUiViewContract<ConversationNavigationInput>(
  'maka.conversations.navigation',
);
export interface FloatingSessionInput {
  chrome: 'floating';
  target: AgentWatchDesktopOverlayOutput_DesktopTarget;
  open(): boolean;
  editNote(note: string): Promise<string | null>;
  engage(): void;
}
export type SessionViewInput = ConversationSessionInput | FloatingSessionInput;
export const conversationSessionView = defineUiViewContract<SessionViewInput>(
  'maka.conversations.session',
);
export const conversationPreviewView = defineUiViewContract<ConversationPreviewInput>(
  'maka.conversations.preview',
);

export interface RoomNavigationLayout {
  /** False while the sidebar is covered, so its marks can rest. */
  visible?: () => boolean;
  contentHeight?: () => number | undefined;
  contentStyle?: () => Record<string, unknown> | undefined;
  scrollbarInset?: () => { left?: number; right?: number } | undefined;
  listMarginEnd?: number;
}

export interface RoomWorkspaceHandle<Element = unknown> {
  navigation(layout?: RoomNavigationLayout): Element;
  navigationExpanded?(): boolean;
  navigationContentHeight?(): number;
  sides(): readonly { render(): Element }[];
  closeSide(): void;
  preferredSide(): number;
  previewShown(): boolean;
  previewFullscreen(): boolean;
  togglePreviewFullscreen(): void;
  previewDialog(): boolean;
  closePreview(): void;
  preview(docked: () => boolean): Element;
  title(): string;
  overlays?(): unknown;
  open(sessionId: string): Promise<boolean>;
  /** Whether the Room is the active, visible, foreground surface in this workspace. */
  viewing?(sessionId: string): boolean;
  /** Evict a hidden room from the hot pool before a split pane mounts it. */
  evictRoom?(sessionId: string): void;
  flush(): Promise<void>;
  leave?(current?: () => boolean): Promise<boolean>;
  /** Sidebar controls for the global top chrome bar. */
  sidebar?: SidebarControl;
  openBeside?(id: string, anchor?: RecallAnchor): void;
  sidePane?(): {
    sessionId(): string | null;
    handle(): Pick<ConversationSessionHandle, 'flushDraft' | 'refreshSession'> | null;
    close(expectedSessionId: string): Promise<boolean>;
  };
}

export interface RoomWorkspaceInput<Element = unknown> {
  directory?: RoomDirectory;
  sessionId(): string | null;
  selectRoom(sessionId: string | null): boolean;
  agentSessionId(): string | null;
  active(): boolean;
  visible(): boolean;
  blocked(): boolean;
  sidebarExpanded(): boolean;
  sidebarHover?(entered: boolean, unmounted?: boolean): void;
  setSidebarExpanded(expanded: boolean): void;
  sidebarWidth(): number;
  openSession(sessionId: string): void;
  openSettings(model?: ModelSelection, page?: string): void;
  openRoom(id: string): void;
  openRoomBeside?(id: string): void;
  /** Room ids currently hosted in split panes on this root, excluded from the main hot pool. */
  besideRoomIds?(): readonly string[];
  attach(handle: RoomWorkspaceHandle<Element>): void;
  flushSessionDraft?(sessionId: string): Promise<boolean>;
  sessionRemoved?(sessionId: string): Promise<boolean>;
  sessionChanged?(sessionId: string): Promise<void>;
}

export const roomWorkspaceView = defineUiViewContract<RoomWorkspaceInput>(
  'maka.conversations.rooms',
);

export const quickPanelView = defineUiViewContract<QuickPanelInput>('maka.quick-launcher.panel');
export const quickToolView = defineUiViewContract<QuickToolInput>('maka.quick-launcher.tool');
/** The workbench's settings page of every quick tool, which holds the tools' own pages. */
export const quickToolsSettings = 'quickTools';

export interface SettingsRoute {
  readonly instance: InstanceId;
  readonly id: string;
}

export interface SettingsViewHandle {
  leave(next: () => void): void;
  busy(): boolean;
}

export interface SettingsViewInput {
  readonly page?: string;
  opened(): boolean;
  /** Increments on explicit openSettings() requests so an already-open Settings dialog can navigate. */
  navigation?(): number;
  close(): void;
  /** Close Settings if needed and open a Stage URI (for example `note://...`) in the main window. */
  openStageUri?(uri: string): boolean;
  /** Close Settings and open an Agent conversation on the active Settings computer. */
  openSession?(sessionId: string): Promise<boolean>;
  /** True when the host renders its own top bar above Settings, so inline title bars are omitted. */
  topChrome?(): boolean;
  /** Host-owned computer selector for the settings navigation. */
  computerSwitcher?(): unknown;
  /** False when configuring a remote/WSL computer rather than the local desktop host. */
  isLocalTarget?(): boolean;
  /** Register Settings leave/busy guards so the host can confirm unsaved edits before switching computers. */
  attach?(handle: SettingsViewHandle): () => void;
  /** Current docked sidebar width from the workbench so Settings aligns its content panel edge. */
  sidebarWidth?(): number;
  readonly model?: ModelSelection;
}

export const settingsViewContract = defineUiViewContract<SettingsViewInput>('maka.settings');

export interface StoragePluginViewInput {
  readonly packageId: string;
  /** Refresh Storage Settings totals after plugin-side cleanup. */
  refreshOverview(): Promise<void>;
  /** Open a Stage URI (for example `note://...`) from the plugin storage manager. */
  openStageUri?(uri: string): boolean;
}

export const storagePluginView =
  defineUiViewContract<StoragePluginViewInput>('maka.storage.plugin');

export interface SettingsPageAction {
  label: string;
  run(): void;
  disabled?: boolean;
}

export interface SettingsPageNavigation<Element = unknown> {
  titleIcon?(): Element;
  title(): string;
  nested(): boolean;
  navigation(): string;
  backLabel?(): string;
  back(): boolean;
  /** Runs `next` now, or after the user discards the page's unsaved changes. */
  leave?(next: () => void): void;
  /** Returns a nested sub-page to its own root after `leave()` clears any unsaved draft. */
  returnToRoot?(): void;
  /** Open the target's subpage and return its local row anchor, or null for a page target. */
  revealTarget?(id: string): string | null;
  recording?(): boolean;
  busy?(): boolean;
  /** The page renders the shared operation error itself instead of the Settings header. */
  ownsError?(): boolean;
  /** The page's one command, drawn beside its title. */
  action?(): SettingsPageAction | null;
  /** Optional quiet secondary command drawn beside `action`. */
  secondaryAction?(): SettingsPageAction | null;
}

export type RealtimeBackendId = 'openai_live' | 'openai_realtime' | 'gemini_live' | 'minicpm';

export interface OpenConnectionsOptions {
  readonly mode?: 'list' | 'new';
  readonly realtimeBackend?: RealtimeBackendId;
  readonly onConnectionSaved?: (connectionId: string) => void;
}

export interface ConnectionsIntent extends OpenConnectionsOptions {
  readonly returnToKey: string;
}

export interface SettingsPageInput<Element = unknown> {
  readonly settings?: {
    attach(navigation: SettingsPageNavigation<Element>): () => void;
    openConnections?(options?: OpenConnectionsOptions): void;
    connectionsIntent?(): ConnectionsIntent | null;
    completeConnectionsIntent?(connectionId?: string): void;
    clearConnectionsIntent?(): void;
  };
}
