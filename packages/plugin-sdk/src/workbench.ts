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
  ClientOperation,
  OperationReply,
  DeploymentRef,
  HistoryTool,
  InstanceId,
  PackageRef,
  UiCatalog,
  UiContribution,
  UiInstance,
  UiRead,
  UiRoot,
  UiTarget,
} from './generated/runtime.js';
import type {
  StageOpenOptions,
  StageSearchContext,
  StageSearchItem,
  StageViewProps,
  UiStageImplementation,
} from './stage.js';

export interface UiSubscription<T = unknown> {
  next(): Promise<T | null>;
  close(): Promise<void>;
}

/** The native client remains available to trusted modules through `maka/host`. */
export interface UiHost {
  hasService(endpoint: string): Promise<boolean>;
  query(endpoint: string, method: string, input: unknown): Promise<unknown>;
  subscribe(endpoint: string, method: string, input: unknown): Promise<UiSubscription>;
  mutation(endpoint: string, method: string, input: unknown): Promise<UiOperation>;
  beginMutation(endpoint: string, method: string, input: unknown): Promise<UiMutation>;
  readUi(input: UiRead): Promise<UiCatalog>;
  settingsMutation(
    endpoint: string,
    method: string,
    input: unknown,
    secret?: string | null,
  ): Promise<unknown>;
}

export interface UiOperation {
  readonly operationId: string;
  readonly reply: OperationReply;
}

export type UiMutationEvent =
  | { kind: 'progress'; value: unknown }
  | { kind: 'not_dispatched' }
  | { kind: 'finished'; reply: OperationReply; cleanupError: string | null };

export interface UiMutation {
  readonly operationId: string;
  next(): Promise<UiMutationEvent | null>;
  cancel(): void;
}

export interface UiOperations {
  pending(): Promise<ClientOperation[]>;
  recover(id: string): Promise<OperationReply>;
  abandon(id: string): Promise<ClientOperation>;
}

export interface UiService {
  query(method: string, input: unknown): Promise<unknown>;
  subscribe(method: string, input: unknown): Promise<UiSubscription>;
  mutation(method: string, input: unknown): Promise<UiOperation>;
  beginMutation(method: string, input: unknown): Promise<UiMutation>;
}

export interface UiStatusItemsCapabilities {
  readonly supported: boolean;
  readonly platform: string;
  readonly maxItemsPerOwner: number;
  readonly maxSvgBytes: number;
  readonly maxMenuItems: number;
  readonly maxMenuDepth: number;
}

export type UiStatusItemIcon =
  | {
      readonly kind: 'svg';
      readonly svg: string;
      /** Target height in points (8..=24, default 18); scaled proportionally up to 256pt width. */
      readonly size?: number;
      readonly template?: boolean;
    }
  | {
      readonly kind: 'pngBase64';
      readonly data: string;
      /** Target height in points (8..=24, default 18); scaled proportionally up to 256pt width. */
      readonly size?: number;
      readonly template?: boolean;
    }
  | {
      readonly kind: 'symbol';
      readonly name: string;
      readonly accessibilityDescription?: string;
      readonly template?: boolean;
    };

export type UiStatusItemLength =
  | { readonly kind: 'variable' }
  | { readonly kind: 'square' }
  | { readonly kind: 'fixed'; readonly points: number };

export type UiStatusMenuItem =
  | {
      readonly kind: 'item';
      readonly id: string;
      readonly label: string;
      readonly enabled?: boolean;
      readonly checked?: boolean;
      readonly submenu?: readonly UiStatusMenuItem[];
    }
  | { readonly kind: 'separator' };

export interface UiStatusItemSpec {
  readonly id: string;
  readonly title?: string | null;
  readonly tooltip?: string | null;
  readonly accessibilityLabel?: string | null;
  readonly icon?: UiStatusItemIcon | null;
  readonly length?: UiStatusItemLength;
  readonly visible?: boolean;
  readonly menu?: readonly UiStatusMenuItem[];
  /**
   * Whether clicks on the status item emit `onClick` events.
   *
   * Defaults to `!menu || menu.length === 0`. When both `observeClick: true`
   * and a non-empty `menu` are provided, primary clicks emit
   * `onClick({ button: 'left', ... })` while secondary clicks (right-click or
   * Control+click) open `menu` natively without emitting
   * `onClick({ button: 'right', ... })`.
   */
  readonly observeClick?: boolean;
  readonly observeScroll?: boolean;
}

export interface UiStatusItemBounds {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface UiStatusItemModifiers {
  readonly shift: boolean;
  readonly control: boolean;
  readonly option: boolean;
  readonly command: boolean;
}

export interface UiStatusItemClickEvent {
  readonly id: string;
  /**
   * Mouse button that triggered the click. `'right'` is only emitted when
   * `observeClick` is enabled and no non-empty `menu` is attached (when a menu
   * is present, secondary click opens the menu instead of emitting `onClick`).
   */
  readonly button: 'left' | 'right';
  readonly modifiers: UiStatusItemModifiers;
  readonly bounds: UiStatusItemBounds | null;
}

export interface UiStatusItemMenuSelectEvent {
  readonly id: string;
  readonly itemId: string;
}

export interface UiStatusItemScrollEvent {
  readonly id: string;
  readonly deltaX: number;
  readonly deltaY: number;
  readonly precise: boolean;
  readonly phase: 'none' | 'began' | 'changed' | 'ended' | 'cancelled' | 'mayBegin';
  readonly bounds: UiStatusItemBounds | null;
}

export interface UiStatusItemUpsertResult {
  readonly supported: boolean;
  readonly id: string;
  readonly created?: boolean;
}

export interface UiStatusItemRemoveResult {
  readonly supported: boolean;
  readonly removed: boolean;
}

export interface UiStatusItemClearResult {
  readonly supported: boolean;
  readonly removed: number;
}

/**
 * Owner-scoped desktop menu bar status items API for a plugin instance.
 *
 * Owner isolation is cooperative API-level scoping rather than a security
 * sandbox boundary: UI plugins share the workbench JS isolate and
 * `capabilities.host = ["*"]`.
 */
export interface UiStatusItems {
  capabilities(): Promise<UiStatusItemsCapabilities>;
  upsert(item: UiStatusItemSpec): Promise<UiStatusItemUpsertResult>;
  remove(id: string): Promise<UiStatusItemRemoveResult>;
  clear(): Promise<UiStatusItemClearResult>;
  onClick(listener: (event: UiStatusItemClickEvent) => void): () => void;
  onMenuSelect(listener: (event: UiStatusItemMenuSelectEvent) => void): () => void;
  onScroll(listener: (event: UiStatusItemScrollEvent) => void): () => void;
}

export interface UiCpuMetrics {
  readonly user: number;
  readonly system: number;
  readonly idle: number;
  readonly nice: number;
  readonly tickWrapBits: number;
}

export interface UiMemoryMetrics {
  readonly totalBytes: number;
  /**
   * Used memory in bytes matching macOS Activity Monitor:
   * `(internalBytes - purgeableBytes) + wiredBytes + compressedBytes`.
   */
  readonly usedBytes: number;
  readonly activeBytes: number;
  readonly internalBytes: number;
  readonly purgeableBytes: number;
  readonly wiredBytes: number;
  readonly compressedBytes: number;
  readonly pageSizeBytes: number;
}

export interface UiDiskMetrics {
  readonly mountPath: string;
  readonly totalBytes: number;
  readonly availableBytes: number;
  readonly usedBytes: number;
}

export interface UiBatteryMetrics {
  readonly percent: number;
  readonly currentCapacity: number;
  readonly maxCapacity: number;
  readonly isCharging: boolean;
  readonly isCharged: boolean;
  readonly powerSource: 'ac' | 'battery' | 'unknown';
  /** Estimated minutes until empty; only populated while discharging. */
  readonly timeToEmptyMinutes: number | null;
  /** Estimated minutes until full charge; only populated while charging. */
  readonly timeToFullMinutes: number | null;
}

export interface UiSystemMetricsSnapshot {
  readonly supported: boolean;
  readonly platform: string;
  readonly cpu: UiCpuMetrics | null;
  readonly memory: UiMemoryMetrics | null;
  readonly disk: UiDiskMetrics | null;
  readonly battery: UiBatteryMetrics | null;
}

export interface UiSystemMetrics {
  snapshot(): Promise<UiSystemMetricsSnapshot>;
}

export type UiDesktopCapability = 'keyMapping' | 'menuBarItems';

export type UiDesktopLeaseRevokeReason =
  | 'userRevoked'
  | 'pluginReleased'
  | 'ownerDisposed'
  | 'superseded'
  | 'connectionClosed'
  | 'shellShutdown'
  | 'permissionRevoked'
  | 'unavailable';

export interface UiDesktopLeaseRequest {
  readonly capability: UiDesktopCapability;
  readonly summary: string;
  readonly details?: readonly string[];
  readonly scopeDigest?: string;
}

export interface UiDesktopLease {
  readonly leaseId: string;
  readonly capability: UiDesktopCapability;
  readonly summary: string;
  readonly details: readonly string[];
  readonly scopeDigest: string | null;
  readonly grantedAtMs: number;
}

export type UiDesktopLeaseRequestResult =
  | { readonly status: 'granted'; readonly lease: UiDesktopLease }
  | {
      readonly status: 'denied';
      readonly reason:
        | 'undeclared'
        | 'invalidRequest'
        | 'userDenied'
        | 'permissionRequired'
        | 'busy'
        | 'unsupported'
        | 'disposed';
    };

export interface UiDesktopLeaseStatus {
  readonly supported: boolean;
  readonly declared: boolean;
  readonly active: boolean;
  readonly leaseId: string | null;
  readonly summary: string | null;
  readonly scopeDigest: string | null;
  readonly grantedAtMs: number | null;
}

export interface UiDesktopLeaseRevokedEvent {
  readonly leaseId: string;
  readonly capability: UiDesktopCapability;
  readonly reason: UiDesktopLeaseRevokeReason;
}

/**
 * Host-brokered leases for privileged cross-application desktop capabilities.
 * Requires matching declarations in `application.ui.desktopCapabilities`.
 * Cooperative API-level scoping in the shared workbench JS isolate; authoritative
 * lease state and teardown live in Rust `desktop-shell`.
 */
export interface UiDesktopLeases {
  request(input: UiDesktopLeaseRequest): Promise<UiDesktopLeaseRequestResult>;
  revoke(leaseId?: string): Promise<{ readonly revoked: boolean }>;
  status(capability: UiDesktopCapability): Promise<UiDesktopLeaseStatus>;
  onRevoked(listener: (event: UiDesktopLeaseRevokedEvent) => void): () => void;
}

export type UiKeyMappingStatusCode =
  | 'inactive'
  | 'active'
  | 'hidMappingUnavailable'
  | 'permissionRequired'
  | 'secureInput'
  | 'invalidRules'
  | 'unavailable'
  | 'unsupported';

/**
 * Optional frontmost-application filter (macOS bundle IDs, matched case-insensitively).
 * When both lists are provided, `frontmostApplicationUnless` takes precedence.
 */
export interface UiKeyMappingAppCondition {
  /** Only match when the frontmost application's bundle ID is in this list. */
  readonly frontmostApplicationIf?: readonly string[];
  /** Skip matching when the frontmost application's bundle ID is in this list. */
  readonly frontmostApplicationUnless?: readonly string[];
}

export interface UiKeyMappingRule extends UiKeyMappingAppCondition {
  /**
   * Source non-modifier, non-CapsLock macOS Carbon virtual key code (ANSI letters/digits,
   * Return, Delete, Escape, Tab, Space, F1-F12, Home/End/PageUp/PageDown/ForwardDelete, arrows).
   */
  readonly fromKey: number;
  /** Source modifier bitmask: 1=Shift, 2=Control, 4=Option, 8=Command (0..15). */
  readonly fromModifiers: number;
  /** Target non-modifier, non-CapsLock macOS Carbon virtual key code. */
  readonly toKey: number;
  /** Target modifier bitmask (0..15). */
  readonly toModifiers: number;
}

/**
 * 1:1 remap exclusively for independent left/right modifier keys and CapsLock
 * (e.g. CapsLock=57 -> LeftControl=59, CapsLock=57 -> Escape=53,
 * RightCommand=54 -> RightOption=61). Non-modifier keys belong in `rules`.
 */
export interface UiKeyMappingModifierRemap extends UiKeyMappingAppCondition {
  /** Source macOS Carbon virtual key code: independent left/right modifier (54..56, 58..62) or CapsLock (57). */
  readonly fromKey: number;
  /** Target macOS Carbon virtual key code (independent left/right modifier or regular key; CapsLock is disallowed). */
  readonly toKey: number;
}

/** Target keystroke emitted when a Tap-Hold key is tapped alone. */
export interface UiKeyMappingKeyAction {
  /** Target non-modifier, non-CapsLock macOS Carbon virtual key code (e.g. Escape=53). */
  readonly key: number;
  /** Optional target modifier bitmask: 1=Shift, 2=Control, 4=Option, 8=Command (0..15). Defaults to 0. */
  readonly modifiers?: number;
}

/**
 * Karabiner-style Tap-Hold rule:
 * - Tapped alone and released within `aloneTimeoutMs` without interruption -> emits `toIfAlone`.
 * - Held (or chorded with another key) -> asserts the held virtual modifiers.
 *
 * Specify exactly one of `toWhileHeld` (generic 4-bit mask mapped to default left-side
 * modifiers) or `toWhileHeldKeys` (explicit left/right modifier key codes).
 */
export interface UiKeyMappingTapHoldRule extends UiKeyMappingAppCondition {
  /** Source macOS Carbon virtual key code (CapsLock=57, independent modifier, or regular key). */
  readonly fromKey: number;
  /** Optional keystroke emitted when tapped alone within `aloneTimeoutMs`. */
  readonly toIfAlone?: UiKeyMappingKeyAction;
  /**
   * Generic virtual modifier bitmask active while held (1..15, e.g. 2=Control, 15=Hyper).
   * Each bit maps to its default left-side modifier key. Mutually exclusive with `toWhileHeldKeys`.
   */
  readonly toWhileHeld?: number;
  /**
   * Side-specific modifier key codes active while held (1..8 distinct keys from
   * 54, 55, 56, 58, 59, 60, 61, 62; e.g. `[62]` to emit RightControl).
   * Mutually exclusive with `toWhileHeld`.
   */
  readonly toWhileHeldKeys?: readonly number[];
  /** Maximum tap duration in ms for `toIfAlone` (default 250, valid range 50..2000). */
  readonly aloneTimeoutMs?: number;
}

/**
 * Runtime evaluation precedence: `tapHoldRules` > `modifierRemaps` > `rules`.
 * Within each array, the first rule whose frontmost-application condition matches wins.
 */
export interface UiKeyMappingApplyRequest {
  readonly leaseId: string;
  /** Chord rules (`fromKey+fromModifiers -> toKey+toModifiers`) for non-modifier, non-CapsLock keys. Backward compatible with v1. */
  readonly rules?: readonly UiKeyMappingRule[];
  /** Optional 1:1 remaps for independent left/right modifier keys and CapsLock. */
  readonly modifierRemaps?: readonly UiKeyMappingModifierRemap[];
  /** Optional Karabiner-style Tap-Hold rules (`toIfAlone` + `toWhileHeld`/`toWhileHeldKeys`). */
  readonly tapHoldRules?: readonly UiKeyMappingTapHoldRule[];
}

export interface UiKeyMappingStatus {
  readonly supported: boolean;
  readonly status: UiKeyMappingStatusCode;
  readonly ruleCount: number;
  readonly activeLeaseId: string | null;
  readonly error?: string;
}

/**
 * Lease-gated global keyboard remapping primitive.
 * Exposed only to local plugins declaring `keyMapping` in `application.ui.desktopCapabilities`.
 *
 * Uses the shared canonical virtual key code allowlist across supported platforms.
 * Platform backends reject unsupported rule features (such as app conditions or
 * `tapHoldRules` on the Windows MVP backend) with `status: 'invalidRules'` and an
 * explanatory `error` rather than silently widening rule scope.
 */
export interface UiKeyMapping {
  apply(request: UiKeyMappingApplyRequest): Promise<UiKeyMappingStatus>;
  status(): Promise<UiKeyMappingStatus>;
  deactivate(): Promise<UiKeyMappingStatus>;
}

/**
 * Optional desktop-shell capabilities exposed to UI plugins when running
 * inside a desktop host environment.
 */
export interface UiDesktop {
  /**
   * Owner-scoped desktop menu bar status items bound to this plugin instance.
   * Cooperative API-level isolation only (plugins share the workbench isolate
   * and `capabilities.host = ["*"]`).
   */
  readonly statusItems?: UiStatusItems;
  /** Stateless pull-only read-only desktop system metrics snapshot. */
  readonly systemMetrics?: UiSystemMetrics;
  /**
   * Host-brokered leases for privileged desktop capabilities declared in
   * `application.ui.desktopCapabilities`.
   */
  readonly leases?: UiDesktopLeases;
  /**
   * Lease-gated global keyboard remapping primitive. Only present on local
   * hosts when the plugin declares `keyMapping` in `application.ui.desktopCapabilities`.
   */
  readonly keyMapping?: UiKeyMapping;
}

export interface UiThemeColors {
  readonly background: string;
  readonly surface: string;
  readonly raised: string;
  readonly text: string;
  readonly secondary: string;
  readonly muted: string;
  readonly accent: string;
  readonly accentHover: string;
  readonly accentText: string;
  readonly onAccent: string;
  readonly action: string;
  readonly actionHover: string;
  readonly onAction: string;
  readonly brand: string;
  readonly warning: string;
  readonly danger: string;
  readonly line: string;
  readonly lineSoft: string;
  readonly pressed: string;
  readonly sidebar: string;
  readonly success: string;
  readonly added: string;
  readonly removed: string;
  readonly scrim: string;
  readonly shadow: string;
  readonly chrome: string;
  readonly panel: string;
  readonly sheet: string;
  readonly card: string;
  readonly cardRaised: string;
  readonly floating: string;
  readonly floatingRaised: string;
}

export type UiSurfaceLevel =
  | 'canvas'
  | 'panel'
  | 'group'
  | 'sheet'
  | 'inline'
  | 'floating'
  | 'modal';

export interface UiSurfaceRecipe {
  readonly level: UiSurfaceLevel;
  readonly background: string;
  readonly border: string;
  readonly borderWidth: number;
  readonly elevation: 0 | 1 | 2 | 3;
  readonly boxShadow: string | null;
  readonly topHighlight: string | null;
  readonly foregrounds: {
    readonly text: string;
    readonly secondary: string;
    readonly muted: string;
    readonly accentText: string;
  };
  readonly states: {
    readonly rest: string;
    readonly quiet: string;
    readonly hover: string;
    readonly selected: string;
    readonly press: string;
  };
  readonly filledStates: {
    readonly rest: string;
    readonly hover: string;
    readonly press: string;
  };
}

export type UiLookId =
  | 'default'
  | 'paper'
  | 'morandi'
  | 'blueprint'
  | 'terminal'
  | 'mono'
  | 'contrast'
  | 'bauhaus'
  | 'brutalist';

export interface UiLookColors {
  readonly background: string;
  readonly foreground: string;
  readonly primary: string;
  readonly card?: string;
  readonly border?: string;
  readonly 'muted-foreground'?: string;
  readonly 'shadow-color'?: string;
}

export interface UiLookThemeVars {
  readonly 'font-sans'?: string | null;
  readonly depth?: 'flat' | 'lifted';
  readonly 'control-shape'?: 'pill' | 'rounded';
  readonly contrast?: 'standard' | 'high';
  readonly 'button-fill'?: 'ink' | 'accent';
  readonly radius?: number;
  readonly 'border-width'?: number;
  readonly 'letter-spacing'?: number;
  readonly 'shadow-x'?: number;
  readonly 'shadow-y'?: number;
  readonly 'shadow-blur'?: number;
  readonly 'shadow-spread'?: number;
  readonly 'shadow-opacity'?: number;
}

export interface UiLook {
  readonly base: UiLookId;
  readonly cssVars: {
    readonly light: UiLookColors;
    readonly dark: UiLookColors;
    readonly theme: UiLookThemeVars;
  };
}

export interface UiSemanticPalette {
  readonly background: string;
  readonly sidebar: string;
  readonly surface: string;
  readonly raised: string;
  readonly text: string;
  readonly secondary: string;
  readonly muted: string;
  readonly accent: string;
  readonly accentHover: string;
  readonly accentText: string;
  readonly onAccent: string;
  readonly action: string;
  readonly actionHover: string;
  readonly actionPress: string;
  readonly onAction: string;
  readonly brand: string;
  readonly line: string;
  readonly lineSoft: string;
  readonly pressed: string;
  readonly highlight: string;
  readonly sidebarText: string;
  readonly sidebarSecondary: string;
  readonly sidebarMuted: string;
  readonly sidebarAccentText: string;
  readonly success: string;
  readonly warning: string;
  readonly danger: string;
  readonly added: string;
  readonly removed: string;
  readonly scrim: string;
  readonly shadow: string;
}

export interface UiMotionTokens {
  readonly hoverIn: number;
  readonly hoverOut: number;
  readonly press: number;
  readonly release: number;
  readonly pressScale: number;
  readonly pressScaleIcon: number;
  readonly overlayEnter: number;
  readonly overlayExit: number;
  readonly panelEnter: number;
  readonly panelExit: number;
  readonly sheetEnter: number;
  readonly sheetExit: number;
  readonly toastEnter: number;
  readonly toastExit: number;
  readonly tooltipDelay: number;
  readonly tooltipWarmGroupWindow: number;
  readonly tooltipEnter: number;
  readonly swapText: number;
  readonly swapIcon: number;
  readonly slide: number;
  readonly collapse: number;
  readonly listEnter: number;
  readonly listExit: number;
  readonly listCollapse: number;
  readonly stagger: number;
  readonly indicatorIn: number;
  readonly indicatorOut: number;
  readonly feedbackDelay: number;
  readonly feedbackMin: number;
  readonly shake: number;
  readonly spin: number;
  readonly pulse: number;
  readonly weight: { readonly stiffness: number; readonly damping: number; readonly mass: number };
  readonly toss: { readonly stiffness: number; readonly damping: number; readonly mass: number };
  readonly springs: {
    readonly move: { readonly stiffness: number; readonly damping: number; readonly mass: number };
    readonly control: {
      readonly stiffness: number;
      readonly damping: number;
      readonly mass: number;
    };
    readonly enter: { readonly stiffness: number; readonly damping: number; readonly mass: number };
  };
  readonly ease: string;
  readonly easeCurve: readonly [number, number, number, number];
  readonly easeExit: string;
  readonly easePop: string;
  readonly easePopCurve: readonly [number, number, number, number];
  readonly easeOut: string;
  readonly easeSwap: string;
  readonly easeDrawer: string;
  readonly distanceEnter: number;
  readonly scaleModal: number;
  readonly scaleDropdownIn: number;
  readonly scaleDropdownOut: number;
  readonly scaleTooltip: number;
}

export interface UiFontSizes {
  readonly micro: number;
  readonly caption: number;
  readonly small: number;
  readonly secondary: number;
  readonly body: number;
  readonly subtitle: number;
  readonly title: number;
  readonly section: number;
  readonly heading: number;
  readonly display: number;
}

export type UiStatusDotTone = 'accent' | 'success' | 'warning' | 'danger' | 'muted';

export interface UiStatusDotRecipe {
  readonly size: number;
  readonly radius: number;
  readonly tone: UiStatusDotTone;
  readonly color: string;
}

export interface UiNshCssVars {
  readonly background: string;
  readonly foreground: string;
  readonly card: string;
  readonly 'card-foreground': string;
  readonly popover: string;
  readonly 'popover-foreground': string;
  readonly primary: string;
  readonly 'primary-foreground': string;
  readonly secondary: string;
  readonly 'secondary-foreground': string;
  readonly muted: string;
  readonly 'muted-foreground': string;
  readonly accent: string;
  readonly 'accent-foreground': string;
  readonly border: string;
  readonly input: string;
  readonly ring: string;
}

export interface UiNshThemePayload {
  readonly cssVars: {
    readonly light: UiNshCssVars;
    readonly dark: UiNshCssVars;
    readonly theme?: { readonly 'font-sans': string };
  };
}

/**
 * Complete static contract matching `ResolvedTheme` from `@maka-agent/ui/tokens`.
 * Provided reactively by the active UI root through `UiContext.ui.theme.resolved()`.
 */
export interface UiResolvedTheme {
  readonly look: UiLook;
  readonly isCustomLook: boolean;
  readonly appearance: 'light' | 'dark';
  readonly dark: boolean;
  readonly terminal: boolean;
  readonly highContrast: boolean;
  readonly reducedMotion: boolean;
  readonly uiScale: number;
  readonly fontWeight: number;
  readonly fontFamily: string | undefined;
  readonly colors: UiSemanticPalette;
  readonly surfaces: Readonly<Record<UiSurfaceLevel, UiSurfaceRecipe>>;
  readonly states: {
    readonly quiet: string;
    readonly hover: string;
    readonly selected: string;
    readonly press: string;
    readonly focusRing: string;
  };
  readonly motion: UiMotionTokens;
  readonly typography: {
    readonly fontSizes: UiFontSizes;
    readonly scaledFontSizes: UiFontSizes;
    readonly baseFontWeight: number;
    readonly letterSpacing: number;
  };
  readonly geometry: {
    readonly elevation: 'flat' | 'lifted' | 'own';
    readonly controlRadius: number;
    readonly modalRadius: number;
    readonly lineWidth: number;
    readonly statusDots: Readonly<Record<UiStatusDotTone, UiStatusDotRecipe>>;
  };
  readonly nshTheme: UiNshThemePayload | null;
}

export interface UiTheme {
  isDark(): boolean;
  /** Semantic palette tokens whose property getters react to appearance and theme changes. */
  readonly colors: UiThemeColors;
  radius(n: number): number;
  lineWidth(): number;
  /**
   * Reactive accessor returning the active `ResolvedTheme` snapshot from the host UI root.
   * Structurally identical to `ResolvedTheme` in `@maka-agent/ui/tokens`.
   */
  resolved?(): UiResolvedTheme;
}

export interface UiToastAction {
  readonly label: string;
  readonly primary?: boolean;
  readonly dismissOnPress?: boolean;
  onPress(): void;
}

export interface UiToastDetails {
  readonly label?: string;
  readonly text: string;
}

export interface UiToastOptions {
  readonly id?: string;
  readonly tone?: 'danger' | 'warning' | 'info';
  readonly title?: string;
  readonly message: string;
  readonly durationMs?: number;
  readonly details?: UiToastDetails;
  readonly persistent?: boolean;
  readonly dismissible?: boolean;
  readonly actions?: readonly UiToastAction[];
}

export interface UiIconProps {
  readonly size?: number;
  readonly color?: string | (() => string);
  readonly filled?: boolean;
}

/**
 * Host-provided overlay coordination so independently bundled plugins share toast queues,
 * modal escape/focus stacking, and hover-peek sidebar holds with the active UI root.
 */
export interface UiOverlays<Element = unknown> {
  toast(input: UiToastOptions): void;
  /** Dismisses an active toast notification by id if supported by the UI root. */
  dismissToast?(id: string): void;
  /** Reactive check for whether any modal dialog/sheet is currently open in the UI root. */
  hasOpenModal?(insideDialog?: boolean): boolean;
  /** Registers an open modal surface with the UI root; returns a release callback. */
  trackModalSurface?(): () => void;
  /** Keeps a floating hover-peek sidebar open while a popup or menu is open; returns a release callback. */
  holdHoverSidebar?(): () => void;
  /** Optional host-level overlay portal wrapper supplied by the UI root. */
  renderOverlay?(content: () => Element): Element;
}

/**
 * Host-provided reactive environment and accessibility context shared with UI plugins.
 */
export interface UiSharedContext {
  readonly locale?: () => string;
  readonly isRtl?: () => boolean;
  readonly highContrast?: () => boolean;
  readonly reducedMotion?: () => boolean;
  readonly uiScale?: () => number;
  readonly isTouchIdiom?: () => boolean;
}

/**
 * Runtime UI contract provided by the active UI root via `UiContext.ui`.
 * Pairs with the build-time `@maka-agent/ui` package so independently bundled first-party
 * and third-party plugins share active theme resolution, icons, overlays, and root context.
 */
export interface UiToolkit<Element = unknown> {
  /** Runtime contract version for capability negotiation. */
  readonly contractVersion?: 1;
  readonly theme: UiTheme;
  icon(name: string, props?: UiIconProps): Element;
  hasIcon?(name: string): boolean;
  toast(input: UiToastOptions): void;
  readonly overlays?: UiOverlays<Element>;
  readonly shared?: UiSharedContext;
}

export interface UiContext<Host = UiHost, Element = unknown> {
  readonly source: DeploymentRef;
  readonly instance: InstanceId;
  readonly package: PackageRef;
  readonly configuration: Readonly<Record<string, unknown>>;
  readonly host: Host;
  /** Application calls use this instance's declared service bindings. */
  readonly application: UiHost;
  readonly services: Readonly<Record<string, readonly UiService[]>>;
  readonly operations: UiOperations;
  readonly runtime: UiRuntime<Element>;
  /** Workbench theme, icons, and toast notifications for UI contributions. */
  readonly ui?: UiToolkit<Element>;
  /** Desktop-shell capabilities, when provided by the host workbench. */
  readonly desktop?: UiDesktop;
  /** JSON returned by this instance's prepareReload, or null on first activation. */
  readonly restored: unknown;
  locale(): string;
  asset(path: string): string;
  openStage(id: string, options?: StageOpenOptions): void;
}

export interface UiCommandContext {
  readonly sessionId: string | null;
  readonly argument?: string;
}

export interface UiViewProps<Element = unknown> {
  readonly context: UiContext<UiHost, Element>;
  readonly runtime: UiRuntime<Element>;
  readonly sessionId: string | null;
  readonly input?: unknown;
}

export interface UiToolProps {
  readonly context: UiContext;
  readonly field: 'arguments' | 'result';
  readonly value: unknown;
  readonly sessionId: string;
  readonly through: number;
  readonly tool: HistoryTool;
  userScroll(): void;
}

export interface UiContributionRef {
  readonly key: string;
  readonly id: string;
  readonly instance: UiInstance;
  readonly declaration: UiContribution;
}

export type UiRootSelection = UiRoot;

declare const uiViewInput: unique symbol;

/** A shared contract name carries its input type without a second runtime schema. */
export interface UiViewContract<Input> {
  readonly id: string;
  readonly [uiViewInput]?: (input: Input) => Input;
}

export function defineUiViewContract<Input>(id: string): UiViewContract<Input> {
  return { id };
}

export interface UiEmbeddedViewProps<Input, Element = unknown> {
  readonly context: UiContext<UiHost, Element>;
  readonly runtime: UiRuntime<Element>;
  readonly input: Input;
}

export interface UiViewImplementation<Input = unknown, Element = unknown> {
  readonly kind: 'view';
  readonly contract: string;
  render(props: UiEmbeddedViewProps<Input, Element>): Element;
}

export interface UiContributionProps<Element = unknown> {
  readonly sessionId: string | null;
  readonly input?: unknown;
  readonly tool?: Omit<UiToolProps, 'context'>;
  readonly stage?: Omit<StageViewProps<unknown, Element>, 'context' | 'runtime'>;
}

export interface UiViewRenderOptions<Element = unknown> {
  readonly loading?: boolean | (() => Element);
}

/** A searchable destination within a contributed settings page. */
export interface SettingsSearchItem {
  readonly id: string;
  readonly title: string;
  readonly keywords: readonly string[];
  readonly group?: string;
}

/** The shared catalog and components; the selected root owns their presentation. */
export interface UiRuntime<Element = unknown> {
  source(): DeploymentRef | null;
  root(): UiRootSelection | null;
  ready(): boolean;
  contributions(): readonly UiContributionRef[];
  stages(): readonly UiContributionRef[];
  stageForScheme(scheme: string): UiContributionRef | undefined;
  stageForExtension?(pathOrExt: string): UiContributionRef | undefined;
  settings(): readonly UiContributionRef[];
  settingsSearch?(page: UiContributionRef): readonly SettingsSearchItem[];
  renderer(presentation: string | null | undefined): UiContributionRef | undefined;
  view<Input>(target: UiTarget, contract: UiViewContract<Input>): UiContributionRef;
  viewState?<Input>(
    target: UiTarget,
    contract: UiViewContract<Input>,
  ): 'loading' | 'active' | 'unavailable';
  renderView<Input>(
    target: UiTarget,
    contract: UiViewContract<Input>,
    input: Input,
    options?: UiViewRenderOptions<Element>,
  ): Element;
  renderStage(
    contribution: UiContributionRef,
    props: Omit<StageViewProps<unknown, Element>, 'context' | 'runtime'>,
  ): Element;
  searchStage(
    contribution: UiContributionRef,
    query: string,
    ctx: StageSearchContext,
  ): Promise<readonly StageSearchItem[]>;
  render(contribution: UiContributionRef, props: UiContributionProps<Element>): Element;
  openStage(target: UiTarget, options?: StageOpenOptions): void;
  openStageUri(uri: string, sessionId?: string | null): boolean;
  hasStageHandler(): boolean;
  commandEnabled(contribution: UiContributionRef, context: UiCommandContext): boolean;
  invoke(
    contribution: UiContributionRef,
    context: UiCommandContext,
    current?: () => boolean,
  ): Promise<boolean>;
  handleStages(
    handler: (contribution: UiContributionRef, options?: StageOpenOptions) => boolean | void,
  ): () => void;
  locale(): string;
  setLocale(locale: string): void;
  reloading(): boolean;
  updateError(): unknown | null;
  retryUpdates(): void;
}

export interface UiRootProps<Element = unknown> {
  readonly context: UiContext<UiHost, Element>;
  readonly runtime: UiRuntime<Element>;
}

export type UiImplementation<Element = unknown> =
  | {
      kind: 'command';
      enabled?(context: UiCommandContext): boolean;
      run(context: UiCommandContext): void | boolean | Promise<void | boolean>;
    }
  | {
      kind: 'root';
      render(props: UiRootProps<Element>): Element;
    }
  | UiViewImplementation<unknown, Element>
  | {
      kind: 'settings';
      search?(): readonly SettingsSearchItem[];
      render(props: UiViewProps<Element>): Element;
    }
  | UiStageImplementation<unknown, Element>
  | { kind: 'tool_renderer'; render(props: UiToolProps): Element };

export type UiExports<Element = unknown> = Readonly<Record<string, UiImplementation<Element>>>;

export interface UiActivation<Element = unknown> {
  readonly exports: UiExports<Element>;
  /** Persist owned edits and return JSON before replacing the shared VM. */
  prepareReload?(): Promise<unknown>;
}

/** Called once under the enabled instance's NSH owner. Use NSH cleanup for resources. */
export interface UiModule<Element = unknown> {
  activate(context: UiContext<UiHost, Element>): UiActivation<Element>;
}
