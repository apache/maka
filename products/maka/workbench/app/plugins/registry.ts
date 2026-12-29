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
  host as shell,
  importModule,
  platform,
  signal,
  untracked,
  type JSX,
  type Signal,
} from 'nsh';
import { host as nativeHost } from 'maka/host';
import type {
  DesktopCapability,
  UiCatalog,
  UiContribution,
  UiInstance as CatalogInstance,
  UiTarget,
} from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import type {
  UiContext,
  UiContributionRef,
  UiContributionProps,
  UiExports,
  UiModule,
  UiRuntime,
  UiService,
  UiOperation,
  UiMutation,
  UiOperations,
  UiSubscription,
  UiCommandContext,
  UiActivation,
  UiHost,
  UiStatusItemClearResult,
  UiStatusItemClickEvent,
  UiStatusItemMenuSelectEvent,
  UiStatusItemRemoveResult,
  UiStatusItems,
  UiStatusItemsCapabilities,
  UiStatusItemScrollEvent,
  UiStatusItemSpec,
  UiStatusItemUpsertResult,
  UiDesktopLeases,
  UiKeyMapping,
  UiSystemMetrics,
  UiSystemMetricsSnapshot,
  UiViewContract,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import type {
  StageOpenOptions,
  StageSearchContext,
  StageSearchItem,
  StageViewProps,
} from '../../../../../packages/plugin-sdk/src/stage.js';
import { UiError } from '../text';
import { Icon, isIconName } from '../Icon';
import { currentLocale, localizedPresentation } from '../locale';
import { getToastStore } from '../toastStore';
import { C, isDark, lineWidth, radius } from '../ui';
import {
  allocateDesktopLeaseOwner,
  createDesktopKeyMappingHandle,
  createDesktopLeasesHandle,
  leaseInstanceIdKey,
  setDeployedDesktopCapabilities,
} from '../desktopLeaseHost';
import { sameValue } from '../../../../../plugins/shared/value';
import { collectStartupPluginIdentities } from './bootTargets';
import { renderContribution, renderEmbeddedView } from './RuntimeView';

// The Host validates JSON maps; their present values cannot be undefined.
type UiInstance = Omit<CatalogInstance, 'contributions'> & {
  contributions: Record<string, UiContribution>;
};
type Catalog = Omit<UiCatalog, 'instances'> & { instances: UiInstance[] };
type Loaded = UiModule<JSX.Element>;
type Exports = UiExports<JSX.Element>;
type Context = UiContext<UiHost, JSX.Element>;
type Bindings = Awaited<ReturnType<typeof nativeHost.bindUi>>;
type Pending = {
  promise: Promise<Exports>;
  resolve(value: Exports): void;
  reject(reason: unknown): void;
};
type State =
  | { kind: 'idle' }
  | ({ kind: 'loading' } & Pending)
  | ({ kind: 'loaded'; module: Loaded; bindings: Bindings } & Pending)
  | {
      kind: 'active';
      module: Loaded;
      activation: UiActivation<JSX.Element>;
      context: Context;
      closeBindings(): void;
    }
  | { kind: 'failed'; reason: unknown };

export type Contribution = UiContributionRef & { entry: PluginEntry };
export type PluginEntry = {
  key: string;
  identity: string;
  source: Catalog['source'];
  instance: UiInstance;
  state: Signal<State>;
  live: boolean;
};
type InstanceIdentity = { instance: UiInstance['instance']; packageId: string };
type RestoredInstance = InstanceIdentity & { state: unknown };
type RestoredUi = { instances: RestoredInstance[] };
type ReconcilePhase =
  | { kind: 'idle' }
  | { kind: 'adopting' }
  | { kind: 'pause_requested' }
  | { kind: 'preparing_reload'; instances: RestoredInstance[] }
  | { kind: 'reload_accepted' };
const targetKey = (target: UiTarget) => JSON.stringify([target.path, target.id]);
const instanceKey = (identity: InstanceIdentity) =>
  JSON.stringify([identity.instance, identity.packageId]);
const contributionKey = (instance: UiInstance['instance'], id: string) =>
  JSON.stringify([instance, id]);
const MAX_STALE_UI_REVISIONS = 32;

export function createPlugins(
  application = nativeHost,
  local = application === nativeHost,
  options?: { preloadStartup?: boolean },
) {
  const preloadStartup = Boolean(options?.preloadStartup);
  const entries = signal<PluginEntry[]>([]);
  const catalog = signal<Catalog | null>(null);
  const ready = signal(false);
  const phase = signal<ReconcilePhase>({ kind: 'idle' });
  const reloading = computed(() => {
    const kind = phase().kind;
    return kind === 'pause_requested' || kind === 'preparing_reload' || kind === 'reload_accepted';
  });
  const updateError = signal<unknown | null>(null);
  const importedPackages = new Set<string>();
  const restored = application.restored as RestoredUi | null;
  const restoredInstances = new Map(
    restored?.instances.map((instance) => [instanceKey(instance), instance.state]),
  );
  let alive = true;
  let nextInstance = 0;
  let watchGeneration = 0;
  let subscription: UiSubscription | undefined;
  let desired: Catalog | null = null;
  type StageHandler = (
    contribution: UiContributionRef,
    options?: StageOpenOptions,
  ) => boolean | void;
  const stageHandlers = signal<readonly StageHandler[]>([]);
  const statusHandles = new Map<string, { api: UiStatusItems; dispose(): void }>();
  const leaseHandles = new Map<
    string,
    {
      owner: string;
      api: UiDesktopLeases;
      keyMapping?: { api: UiKeyMapping; dispose(): void };
      dispose(): void;
    }
  >();
  const hasShell = () =>
    Boolean(shell && typeof shell.available === 'function' && shell.available()) &&
    platform.os !== 'web';
  // Owner scoping here is cooperative API-level isolation: UI plugins execute in
  // the shared workbench JS isolate with `capabilities.host = ["*"]`, so this
  // binds each plugin's `ctx.statusItems` handle to its own owner key without
  // acting as a sandbox boundary against direct `nsh.host` calls.
  const createStatusHandle = (owner: string) => {
    let disposed = false;
    const unsubs = new Set<() => void>();
    const subscribe = <TRaw extends { owner?: unknown }, TOut>(
      eventName: string,
      map: (raw: TRaw) => TOut,
      listener: (event: TOut) => void,
    ) => {
      if (disposed || !hasShell()) return () => {};
      let active = true;
      const off = shell.on<TRaw>(eventName, (payload) => {
        if (!active || disposed || !payload || typeof payload !== 'object') return;
        if (payload.owner !== owner) return;
        listener(map(payload));
      });
      const unsub = () => {
        if (!active) return;
        active = false;
        unsubs.delete(unsub);
        off();
      };
      unsubs.add(unsub);
      return unsub;
    };
    const api: UiStatusItems = {
      capabilities() {
        if (!hasShell()) {
          return Promise.resolve<UiStatusItemsCapabilities>({
            supported: false,
            platform: 'unsupported',
            maxItemsPerOwner: 0,
            maxSvgBytes: 0,
            maxMenuItems: 0,
            maxMenuDepth: 0,
          });
        }
        return shell.call<UiStatusItemsCapabilities>('statusItems.capabilities');
      },
      upsert(item: UiStatusItemSpec) {
        if (disposed) return Promise.reject(new UiError('Plugin was disabled or replaced.'));
        if (!hasShell()) {
          return Promise.resolve<UiStatusItemUpsertResult>({ supported: false, id: item.id });
        }
        return shell.call<UiStatusItemUpsertResult>('statusItems.upsert', {
          ...item,
          owner,
        });
      },
      remove(id: string) {
        if (disposed) return Promise.reject(new UiError('Plugin was disabled or replaced.'));
        if (!hasShell()) {
          return Promise.resolve<UiStatusItemRemoveResult>({ supported: false, removed: false });
        }
        return shell.call<UiStatusItemRemoveResult>('statusItems.remove', { owner, id });
      },
      clear() {
        if (disposed || !hasShell()) {
          return Promise.resolve<UiStatusItemClearResult>({ supported: false, removed: 0 });
        }
        return shell.call<UiStatusItemClearResult>('statusItems.clear', { owner });
      },
      onClick(listener) {
        return subscribe<UiStatusItemClickEvent & { owner?: unknown }, UiStatusItemClickEvent>(
          'statusItems.click',
          ({ id, button, modifiers, bounds }) => ({ id, button, modifiers, bounds }),
          listener,
        );
      },
      onMenuSelect(listener) {
        return subscribe<
          UiStatusItemMenuSelectEvent & { owner?: unknown },
          UiStatusItemMenuSelectEvent
        >('statusItems.menuSelect', ({ id, itemId }) => ({ id, itemId }), listener);
      },
      onScroll(listener) {
        return subscribe<UiStatusItemScrollEvent & { owner?: unknown }, UiStatusItemScrollEvent>(
          'statusItems.scroll',
          ({ id, deltaX, deltaY, precise, phase, bounds }) => ({
            id,
            deltaX,
            deltaY,
            precise,
            phase,
            bounds,
          }),
          listener,
        );
      },
    };
    const dispose = () => {
      if (disposed) return;
      disposed = true;
      for (const unsub of [...unsubs]) unsub();
      unsubs.clear();
      if (hasShell()) {
        void shell.call('statusItems.clear', { owner }).catch(() => undefined);
      }
    };
    return { api, dispose };
  };
  const disposeStatusItems = (owner: string) => {
    const handle = statusHandles.get(owner);
    if (!handle) return;
    statusHandles.delete(owner);
    handle.dispose();
  };
  const disposeDesktopLeases = (entryKey: string) => {
    const handle = leaseHandles.get(entryKey);
    if (!handle) return;
    leaseHandles.delete(entryKey);
    handle.keyMapping?.dispose();
    handle.dispose();
  };
  const disposeAllDesktopLeases = () => {
    for (const entryKey of [...leaseHandles.keys()]) {
      disposeDesktopLeases(entryKey);
    }
  };
  const sameCapabilities = (
    left?: readonly DesktopCapability[],
    right?: readonly DesktopCapability[],
  ) => {
    const a = left ?? [];
    const b = right ?? [];
    return a.length === b.length && a.every((cap, index) => cap === b[index]);
  };
  const systemMetrics: UiSystemMetrics = {
    snapshot() {
      if (!hasShell()) {
        return Promise.resolve<UiSystemMetricsSnapshot>({
          supported: false,
          platform: 'unsupported',
          cpu: null,
          memory: null,
          disk: null,
          battery: null,
        });
      }
      return shell.call<UiSystemMetricsSnapshot>('systemMetrics.snapshot');
    },
  };
  const contributions = computed<Contribution[]>(() =>
    entries().flatMap((entry) =>
      Object.entries(entry.instance.contributions).map(([id, declaration]) => ({
        key: `${entry.key}/${id}`,
        id,
        entry,
        instance: entry.instance,
        declaration,
      })),
    ),
  );
  const byTarget = computed(
    () =>
      new Map(
        contributions().map((item) => [targetKey({ path: item.instance.path, id: item.id }), item]),
      ),
  );
  const byInstance = computed(
    () =>
      new Map(
        contributions().map((item) => [contributionKey(item.instance.instance, item.id), item]),
      ),
  );
  const resolveContribution = (reference: UiContributionRef) =>
    byInstance().get(contributionKey(reference.instance.instance, reference.id));
  const stages = computed(() =>
    contributions()
      .filter((item) => item.declaration.kind === 'stage')
      .sort((a, b) => {
        const orderA = a.declaration.kind === 'stage' ? (a.declaration.order ?? 100) : 100;
        const orderB = b.declaration.kind === 'stage' ? (b.declaration.order ?? 100) : 100;
        return orderA - orderB || a.key.localeCompare(b.key);
      }),
  );
  const stageByScheme = computed(
    () =>
      new Map(
        stages().flatMap((item) =>
          item.declaration.kind === 'stage'
            ? (item.declaration.schemes ?? []).map(
                (scheme) => [scheme.toLowerCase(), item] as const,
              )
            : [],
        ),
      ),
  );
  const stageByExtension = computed(
    () =>
      new Map(
        stages().flatMap((item) =>
          item.declaration.kind === 'stage'
            ? (item.declaration.extensions ?? []).map((ext) => [ext.toLowerCase(), item] as const)
            : [],
        ),
      ),
  );
  const resolveExtension = (pathOrExt: string): string | null => {
    const clean = pathOrExt.trim().split(/[?#]/)[0] ?? '';
    const dot = clean.lastIndexOf('.');
    if (dot < 0 || dot < clean.lastIndexOf('/') || dot < clean.lastIndexOf('\\')) return null;
    return clean.slice(dot).toLowerCase();
  };
  const settings = computed(() =>
    contributions().filter((item) => item.declaration.kind === 'settings'),
  );
  const renderers = computed(
    () =>
      new Map(
        contributions().flatMap((item) =>
          item.declaration.kind === 'tool_renderer'
            ? [[item.declaration.presentation, item] as const]
            : [],
        ),
      ),
  );
  const startupEntries = computed<PluginEntry[]>(() => {
    const identities = collectStartupPluginIdentities(catalog());
    if (identities.length === 0) return [];
    const byId = new Map(entries().map((entry) => [entry.identity, entry]));
    return identities.flatMap((identity) => {
      const entry = byId.get(identity);
      return entry ? [entry] : [];
    });
  });
  const rootContribution = computed(() => {
    const selected = catalog()?.ui;
    return selected
      ? (byInstance().get(JSON.stringify([selected.instance, selected.id])) ?? null)
      : null;
  });
  const current = (item: Contribution) => alive && item.entry.live;
  const fail = (entry: PluginEntry, reason: unknown) => {
    if (!entry.live) return;
    disposeStatusItems(entry.key);
    disposeDesktopLeases(entry.key);
    const previous = entry.state();
    entry.state.set({ kind: 'failed', reason });
    if (previous.kind === 'loaded') closeBindings(previous.bindings);
    if (previous.kind === 'loading' || previous.kind === 'loaded') previous.reject(reason);
  };
  const closeBindings = (bindings: Bindings) => {
    void bindings.close().catch((reason) => {
      if (alive) updateError.set(reason);
      else console.error(reason);
    });
  };
  const retire = (entry: PluginEntry, forceDispose = false) => {
    entry.live = false;
    const state = entry.state();
    // Active entries keep status items and desktop leases until PluginActivation's LIFO cleanup
    // runs the plugin's own cleanups first, unless the whole registry is tearing down.
    if (state.kind === 'active' && !forceDispose) return;
    disposeStatusItems(entry.key);
    disposeDesktopLeases(entry.key);
    if (state.kind === 'loading' || state.kind === 'loaded')
      state.reject(new UiError('Plugin was disabled or replaced.'));
    if (state.kind === 'loaded') closeBindings(state.bindings);
    if (state.kind === 'active') state.closeBindings();
  };
  const sameRuntimeInstance = (existing: PluginEntry, next: UiInstance) =>
    existing.instance.package.revision === next.package.revision &&
    existing.instance.definitionBasis === next.definitionBasis &&
    existing.instance.bindingBasis === next.bindingBasis &&
    sameCapabilities(existing.instance.desktopCapabilities, next.desktopCapabilities);
  const validate = (value: Catalog) => {
    const presentation = new Set<string>();
    for (const instance of value.instances) {
      for (const declaration of Object.values(instance.contributions)) {
        if (declaration.kind !== 'tool_renderer') continue;
        if (presentation.has(declaration.presentation))
          throw new UiError('Multiple plugins render the same tool presentation: {presentation}', {
            presentation: declaration.presentation,
          });
        presentation.add(declaration.presentation);
      }
    }
  };
  const adopt = (value: Catalog) => {
    const old = new Map(entries().map((entry) => [entry.identity, entry]));
    const next = value.instances.map((instance) => {
      const identity = JSON.stringify(instance.instance);
      const existing = old.get(identity);
      old.delete(identity);
      if (existing && sameRuntimeInstance(existing, instance)) {
        existing.source = value.source;
        existing.instance = instance;
        return existing;
      }
      if (existing) retire(existing);
      return {
        key: `ui-${++nextInstance}`,
        identity,
        source: value.source,
        instance,
        state: signal<State>({ kind: 'idle' }),
        live: true,
      };
    });
    batch(() => {
      old.forEach((entry) => {
        restoredInstances.delete(instanceKey(identityFor(entry)));
        retire(entry);
      });
      entries.set(next);
      catalog.set(value);
      if (local) {
        const declared: DesktopCapability[] = [];
        for (const instance of value.instances) {
          for (const cap of instance.desktopCapabilities ?? []) {
            declared.push(cap);
          }
        }
        setDeployedDesktopCapabilities(declared);
      }
      ready.set(true);
      updateError.set(null);
    });
    if (preloadStartup) {
      for (const entry of untracked(startupEntries)) {
        if (entry.state().kind === 'idle') void load(entry).catch(() => undefined);
      }
    }
  };
  const needsReload = (value: Catalog) => {
    const previous = catalog();
    if (!previous) return false;
    if (!sameValue(previous.ui ?? null, value.ui ?? null)) return true;
    const rootIdentity = previous.ui ? JSON.stringify(previous.ui.instance) : null;
    if (rootIdentity) {
      const rootEntry = entries().find((entry) => entry.identity === rootIdentity);
      if (rootEntry && rootEntry.state().kind === 'active') {
        const nextRoot = value.instances.find(
          (instance) => JSON.stringify(instance.instance) === rootIdentity,
        );
        if (!nextRoot || !sameRuntimeInstance(rootEntry, nextRoot)) return true;
      }
    }
    const activePackages = new Set(value.instances.map((instance) => instance.package.revision));
    let stalePackages = 0;
    for (const revision of importedPackages) {
      if (!activePackages.has(revision)) stalePackages += 1;
    }
    return stalePackages >= MAX_STALE_UI_REVISIONS;
  };
  const identityFor = (entry: PluginEntry): InstanceIdentity => ({
    instance: entry.instance.instance,
    packageId: entry.instance.package.id,
  });
  const reconcile = async () => {
    if (phase().kind !== 'idle' || !alive || !desired) return;
    const target = desired;
    phase.set({ kind: 'adopting' });
    try {
      validate(target);
      if (local && needsReload(target)) {
        phase.set({ kind: 'pause_requested' });
        await application.beginUiReload();
        const held: Extract<ReconcilePhase, { kind: 'preparing_reload' }> = {
          kind: 'preparing_reload',
          instances: [],
        };
        phase.set(held);
        if (!alive) return;
        for (const entry of entries()) {
          const state = entry.state();
          if (state.kind !== 'active') continue;
          const snapshot = (await state.activation.prepareReload?.()) ?? null;
          if (!alive) return;
          held.instances.push({ ...identityFor(entry), state: snapshot });
        }
        if (!alive) return;
        validate(desired!);
        if (needsReload(desired!)) {
          disposeAllDesktopLeases();
          application.reloadUi({ instances: held.instances });
          phase.set({ kind: 'reload_accepted' });
          return;
        }
        application.cancelUiReload();
        phase.set({ kind: 'adopting' });
      }
      const preparedByEntry = new Map<PluginEntry, unknown>();
      let next = desired!;
      while (true) {
        validate(next);
        if (local && needsReload(next)) {
          // A root UI update arrived during prepareReload; let finally re-enter reconcile.
          return;
        }
        const nextByIdentity = new Map(
          next.instances.map((instance) => [JSON.stringify(instance.instance), instance]),
        );
        const pendingHotSwaps: Array<{
          entry: PluginEntry;
          prepareReload: NonNullable<UiActivation<JSX.Element>['prepareReload']>;
        }> = [];
        for (const entry of entries()) {
          if (preparedByEntry.has(entry)) continue;
          const state = entry.state();
          if (state.kind !== 'active' || !state.activation.prepareReload) continue;
          const replacement = nextByIdentity.get(entry.identity);
          if (replacement && !sameRuntimeInstance(entry, replacement)) {
            pendingHotSwaps.push({ entry, prepareReload: state.activation.prepareReload });
          }
        }
        if (pendingHotSwaps.length === 0) break;
        for (const item of pendingHotSwaps) {
          const snapshot = (await item.prepareReload()) ?? null;
          if (!alive) return;
          preparedByEntry.set(item.entry, snapshot);
        }
        next = desired!;
      }
      const finalByIdentity = new Map(
        next.instances.map((instance) => [JSON.stringify(instance.instance), instance]),
      );
      for (const [entry, state] of preparedByEntry) {
        const replacement = finalByIdentity.get(entry.identity);
        if (replacement && !sameRuntimeInstance(entry, replacement)) {
          restoredInstances.set(instanceKey(identityFor(entry)), state);
        }
      }
      desired = null;
      adopt(next);
    } catch (reason) {
      if (alive) updateError.set(reason);
    } finally {
      if (phase().kind !== 'reload_accepted') {
        if (phase().kind === 'preparing_reload') {
          try {
            application.cancelUiReload();
          } catch (reason) {
            if (alive) updateError.set(reason);
            else console.error(reason);
          }
        }
        phase.set({ kind: 'idle' });
        if (desired && desired !== target) void reconcile();
      }
    }
  };
  const publish = (value: Catalog) => {
    desired = value;
    void reconcile();
  };
  const refresh = async () => {
    const generation = ++watchGeneration;
    const isCurrent = () => alive && generation === watchGeneration;
    try {
      const previous = subscription;
      await previous?.close();
      if (!isCurrent()) return;
      if (subscription === previous) subscription = undefined;
      let previousWatchSource: Catalog['source'] | null = null;
      let interruption: unknown = null;
      while (isCurrent()) {
        await application.refresh();
        if (!isCurrent()) return;
        const first = (await application.readUi({})) as Catalog;
        if (!isCurrent()) return;
        if (previousWatchSource) {
          if (sameValue(previousWatchSource, first.source))
            throw interruption ?? new UiError('The interface update could not be completed.');
          interruption = null;
        }
        const initialPublish = catalog() === null;
        if (initialPublish) publish(first);
        const stream = (await application.subscribe('management', 'watch', {
          source: first.source,
        })) as UiSubscription<Catalog['source']>;
        if (!isCurrent()) {
          await stream.close();
          return;
        }
        subscription = stream;
        if (!initialPublish) publish(first);
        try {
          for (;;) {
            const source = await stream.next();
            if (!isCurrent()) return;
            if (source === null) break;
            const next = (await application.readUi({ source })) as Catalog;
            if (!isCurrent()) return;
            await application.refresh();
            if (!isCurrent()) return;
            interruption = null;
            publish(next);
          }
        } catch (reason) {
          if (!isCurrent()) return;
          interruption = reason;
          updateError.set(reason);
        } finally {
          if (isCurrent() && subscription === stream) {
            subscription = undefined;
            await stream.close();
          }
        }
        if (!isCurrent()) return;
        previousWatchSource = first.source;
      }
    } catch (reason) {
      if (isCurrent()) updateError.set(reason);
    }
  };
  const load = (entry: PluginEntry): Promise<Exports> => {
    if (!entry.live) return Promise.reject(new UiError('Plugin was disabled or replaced.'));
    const state = entry.state();
    if (state.kind === 'active') return Promise.resolve(state.activation.exports);
    if (state.kind === 'loading' || state.kind === 'loaded') return state.promise;
    if (state.kind === 'failed') return Promise.reject(state.reason);
    let resolve!: Pending['resolve'], reject!: Pending['reject'];
    const promise = new Promise<Exports>((yes, no) => {
      resolve = yes;
      reject = no;
    });
    const pending = { promise, resolve, reject };
    entry.state.set({ kind: 'loading', ...pending });
    const id = `maka-ui-${entry.instance.package.revision.replace(/^sha256-/, '')}.js`;
    // A pending import may finish after its instance leaves the catalog.
    importedPackages.add(entry.instance.package.revision);
    const customLoader = (
      application as { loadUiModule?: (moduleId: string, packageId: string) => Promise<Loaded> }
    ).loadUiModule;
    const loaded =
      typeof customLoader === 'function'
        ? customLoader(id, entry.instance.package.id)
        : importModule<Loaded>(id);
    void loaded
      .then(async (module) => {
        if (!entry.live) return;
        const bindings = await application.bindUi(
          entry.source,
          entry.instance.instance,
          entry.instance.definitionBasis,
        );
        if (!entry.live) {
          closeBindings(bindings);
          return;
        }
        entry.state.set({ kind: 'loaded', module, bindings, ...pending });
      })
      .catch((reason) => fail(entry, reason));
    return promise;
  };
  const openStage = (contribution: Contribution, options?: StageOpenOptions): boolean => {
    if (reloading() || !current(contribution) || contribution.declaration.kind !== 'stage')
      return false;
    const activeHandler = untracked(stageHandlers).at(-1);
    if (!activeHandler) throw new Error('The selected root UI does not handle stage tabs.');
    return activeHandler(contribution, options) !== false;
  };
  const contextFor = (entry: PluginEntry): Context => {
    const state = entry.state();
    if (state.kind === 'active') return state.context;
    if (state.kind !== 'loaded') throw new UiError('Plugin services are not ready.');
    const bindings = state.bindings;
    const source = entry.source;
    const instance = entry.instance;
    const services: Record<string, UiService[]> = Object.fromEntries(
      Object.entries(bindings.imports as Record<string, string[]>).map(([name, locators]) => [
        name,
        locators.map((locator) => ({
          query: (method: string, input: unknown) => bindings.query(locator, method, input),
          subscribe: (method: string, input: unknown) =>
            bindings.subscribe(locator, method, input) as Promise<UiSubscription>,
          mutation: (method: string, input: unknown) =>
            bindings.mutation(locator, method, input) as Promise<UiOperation>,
          beginMutation: (method: string, input: unknown) =>
            bindings.beginMutation(locator, method, input) as Promise<UiMutation>,
        })),
      ]),
    );
    const restoredKey = instanceKey(identityFor(entry));
    const restoredState = restoredInstances.get(restoredKey) ?? null;
    restoredInstances.delete(restoredKey);
    return {
      source,
      instance: instance.instance,
      package: instance.package,
      configuration: instance.configuration as Readonly<Record<string, unknown>>,
      locale: currentLocale,
      host: application as unknown as UiHost,
      application: bindings.application() as unknown as UiHost,
      services,
      operations: {
        pending: () => bindings.pending(),
        recover: (id) => bindings.recover(id),
        abandon: (id) => bindings.abandon(id),
      } as UiOperations,
      runtime,
      ui: {
        theme: {
          isDark,
          colors: C,
          radius,
          lineWidth,
        },
        icon(name, props) {
          const resolved = isIconName(name) ? name : 'app';
          return Icon({
            name: resolved,
            get size() {
              return props?.size;
            },
            get filled() {
              return props?.filled;
            },
            get color() {
              const color = props?.color;
              return typeof color === 'function' ? color() : (color ?? C.secondary);
            },
          });
        },
        toast(input) {
          getToastStore().show({
            tone: input.tone,
            title: input.title,
            message: input.message,
            durationMs: input.durationMs,
          });
        },
      },
      desktop: {
        statusItems: (() => {
          let handle = statusHandles.get(entry.key);
          if (!handle) {
            handle = createStatusHandle(entry.key);
            statusHandles.set(entry.key, handle);
          }
          return handle.api;
        })(),
        systemMetrics,
        ...(local
          ? (() => {
              let handle = leaseHandles.get(entry.key);
              if (!handle) {
                const owner = allocateDesktopLeaseOwner();
                const pluginName =
                  (instance.presentation &&
                    localizedPresentation(instance.presentation).displayName) ||
                  instance.path.join(' / ') ||
                  instance.package.id;
                const declared = instance.desktopCapabilities ?? [];
                const leasesHandle = createDesktopLeasesHandle({
                  owner,
                  instanceId: leaseInstanceIdKey(instance.instance),
                  packageId: instance.package.id,
                  pluginName,
                  declaredCapabilities: declared,
                });
                const keyMapping = declared.includes('keyMapping')
                  ? createDesktopKeyMappingHandle(owner)
                  : undefined;
                handle = {
                  owner,
                  api: leasesHandle.api,
                  keyMapping,
                  dispose: leasesHandle.dispose,
                };
                leaseHandles.set(entry.key, handle);
              }
              return {
                leases: handle.api,
                ...(handle.keyMapping ? { keyMapping: handle.keyMapping.api } : {}),
              };
            })()
          : {}),
      },
      restored: restoredState,
      asset: (path) => {
        const directory = instance.module.slice(0, instance.module.lastIndexOf('/') + 1);
        const target = path.startsWith('asset:/') ? path.slice('asset:/'.length) : path;
        const parts: string[] = [];
        for (const part of `${target.startsWith('/') ? '' : directory}${target}`.split('/')) {
          if (!part || part === '.') continue;
          if (part === '..' && parts.length && parts.at(-1) !== '..') parts.pop();
          else parts.push(part);
        }
        return `asset:/plugin/${encodeURIComponent(JSON.stringify({ source, package: instance.package }))}/${parts.map(encodeURIComponent).join('/')}`;
      },
      openStage(id, options) {
        const contribution = byInstance().get(JSON.stringify([instance.instance, id]));
        if (!contribution || contribution.declaration.kind !== 'stage')
          throw new Error(`Unknown plugin stage: ${id}`);
        openStage(contribution, options);
      },
    };
  };
  const activate = (entry: PluginEntry, module: Loaded) => {
    const pending = entry.state();
    if (reloading() || !entry.live || pending.kind !== 'loaded' || pending.module !== module)
      return;
    let bindingsClosed = false;
    const closeOnce = () => {
      if (bindingsClosed) return;
      bindingsClosed = true;
      closeBindings(pending.bindings);
    };
    cleanup(() => {
      disposeStatusItems(entry.key);
      disposeDesktopLeases(entry.key);
      closeOnce();
      const state = entry.state();
      if (entry.live && state.kind === 'active' && state.module === module)
        entry.state.set({ kind: 'idle' });
    });
    try {
      if (typeof module.activate !== 'function')
        throw new UiError('UI module must export activate(context).');
      const context = contextFor(entry);
      const activation = module.activate(context);
      if (
        !activation ||
        typeof activation !== 'object' ||
        (activation.prepareReload !== undefined && typeof activation.prepareReload !== 'function')
      )
        throw new UiError('UI activate(context) must return an activation.');
      const exports = activation.exports;
      const declarations = entry.instance.contributions;
      if (!exports || typeof exports !== 'object' || Array.isArray(exports))
        throw new UiError('UI activate(context) must return its declared contributions.');
      for (const [id, declaration] of Object.entries(declarations)) {
        const implementation = exports[id];
        if (
          !implementation ||
          implementation.kind !== declaration.kind ||
          (implementation.kind === 'command'
            ? typeof implementation.run !== 'function' ||
              (implementation.enabled !== undefined && typeof implementation.enabled !== 'function')
            : typeof implementation.render !== 'function') ||
          (declaration.kind === 'view' &&
            (implementation.kind !== 'view' || implementation.contract !== declaration.contract)) ||
          (implementation.kind === 'stage' &&
            implementation.search !== undefined &&
            typeof implementation.search !== 'function')
        )
          throw new UiError('Plugin contribution does not match its declaration: {contribution}', {
            contribution: id,
          });
      }
      for (const id of Object.keys(exports))
        if (!(id in declarations))
          throw new UiError('Plugin returned an undeclared contribution: {contribution}', {
            contribution: id,
          });
      entry.state.set({ kind: 'active', module, activation, context, closeBindings: closeOnce });
      pending.resolve(exports);
    } catch (reason) {
      fail(entry, reason);
    }
  };
  const invoke = async (
    reference: UiContributionRef,
    context: UiCommandContext,
    isCurrent: () => boolean = () => true,
  ) => {
    const contribution = resolveContribution(reference);
    if (!contribution || reloading() || !isCurrent()) return false;
    const exports = await load(contribution.entry);
    if (!current(contribution) || reloading() || !isCurrent()) return false;
    const implementation = exports[contribution.id];
    if (implementation.kind !== 'command' || implementation.enabled?.(context) === false)
      return false;
    return (await implementation.run(context)) !== false;
  };
  const retry = (entry: PluginEntry) => {
    if (entry.live) entry.state.set({ kind: 'idle' });
  };
  const view = <Input>(target: UiTarget, contract: UiViewContract<Input>): Contribution => {
    const contribution = byTarget().get(targetKey(target));
    if (!contribution)
      throw new UiError('Unknown UI view: {view}', {
        view: `${target.path.join(' / ')} / ${target.id}`,
      });
    if (contribution.declaration.kind !== 'view')
      throw new UiError('UI contribution is not an embedded view: {view}', { view: target.id });
    if (contribution.declaration.contract !== contract.id)
      throw new UiError('UI view {view} does not implement contract {contract}.', {
        view: target.id,
        contract: contract.id,
      });
    return contribution;
  };
  const runtime: UiRuntime<JSX.Element> = {
    source: () => catalog()?.source ?? null,
    root: () => catalog()?.ui ?? null,
    ready,
    contributions,
    stages,
    stageForScheme: (scheme: string) => stageByScheme().get(scheme.toLowerCase()),
    stageForExtension: (pathOrExt: string) => {
      const ext = resolveExtension(pathOrExt);
      return ext ? stageByExtension().get(ext) : undefined;
    },
    settings,
    renderer: (presentation) => (presentation == null ? undefined : renderers().get(presentation)),
    view,
    viewState(target, contract) {
      if (!ready() || reloading()) return 'loading';
      const contribution = byTarget().get(targetKey(target));
      if (
        !contribution ||
        contribution.declaration.kind !== 'view' ||
        contribution.declaration.contract !== contract.id
      ) {
        return 'unavailable';
      }
      const kind = contribution.entry.state().kind;
      if (kind === 'active') return 'active';
      if (kind === 'failed') return 'unavailable';
      return 'loading';
    },
    renderView(target, contract, input, options) {
      return renderEmbeddedView(manager, target, contract.id, input, options);
    },
    renderStage(
      reference: UiContributionRef,
      stage: Omit<StageViewProps<unknown, JSX.Element>, 'context' | 'runtime'>,
    ) {
      return renderContribution(manager, reference, { sessionId: stage.sessionId, stage });
    },
    async searchStage(
      reference: UiContributionRef,
      query: string,
      ctx: StageSearchContext,
    ): Promise<readonly StageSearchItem[]> {
      const contribution = resolveContribution(reference);
      if (!contribution || reloading() || contribution.declaration.kind !== 'stage') return [];
      const exports = await load(contribution.entry);
      if (!current(contribution) || reloading()) return [];
      const implementation = exports[contribution.id];
      if (implementation?.kind !== 'stage' || !implementation.search) return [];
      return implementation.search(query, ctx);
    },
    render(reference: UiContributionRef, props: UiContributionProps<JSX.Element>) {
      return renderContribution(manager, reference, props);
    },
    invoke,
    settingsSearch(reference) {
      const state = resolveContribution(reference)?.entry.state();
      if (state?.kind !== 'active') return [];
      const impl = state.activation.exports[reference.id];
      return impl?.kind === 'settings' ? (impl.search?.() ?? []) : [];
    },
    commandEnabled(reference, context) {
      const contribution = resolveContribution(reference);
      if (!contribution || reloading()) return false;
      const state = contribution.entry.state();
      if (state.kind === 'idle')
        void Promise.resolve()
          .then(() => load(contribution.entry))
          .catch((reason) => fail(contribution.entry, reason));
      if (state.kind !== 'active') return false;
      const implementation = state.activation.exports[contribution.id];
      return implementation.kind === 'command' && (implementation.enabled?.(context) ?? true);
    },
    openStage(target, options) {
      const contribution = byTarget().get(targetKey(target));
      if (!contribution || contribution.declaration.kind !== 'stage')
        throw new Error(`Unknown plugin stage: ${target.id}`);
      openStage(contribution, options);
    },
    openStageUri(uri, sessionId) {
      if (untracked(stageHandlers).length === 0) return false;
      const match = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(uri);
      if (!match) return false;
      const contribution = stageByScheme().get(match[1].toLowerCase());
      if (!contribution) return false;
      return openStage(contribution, {
        tabKey:
          contribution.declaration.kind === 'stage' && contribution.declaration.singleton
            ? contribution.id
            : uri,
        params: { uri },
        sessionId,
      });
    },
    hasStageHandler() {
      return stageHandlers().length > 0;
    },
    handleStages(handler) {
      stageHandlers.set([...untracked(stageHandlers).filter((h) => h !== handler), handler]);
      return () => {
        stageHandlers.set(untracked(stageHandlers).filter((h) => h !== handler));
      };
    },
    locale: currentLocale,
    setLocale: (locale) => currentLocale.set(locale),
    reloading,
    updateError,
    retryUpdates() {
      void refresh();
    },
  };
  const manager = {
    runtime,
    entries,
    startupEntries,
    rootContribution,
    resolveContribution,
    resolveView: view,
    load,
    activate,
    fail,
    retry,
    contextFor,
  };
  const snapshotOff =
    local && hasShell()
      ? shell.on<{ token?: string }>('desktop.snapshotUiState', (payload) => {
          const token = typeof payload?.token === 'string' ? payload.token : '';
          if (!token || !alive) return;
          void (async () => {
            const activeEntries = untracked(entries).flatMap((entry) => {
              const state = entry.state();
              return state.kind === 'active' ? [{ entry, state }] : [];
            });
            const snapshotTimeout = Symbol('snapshotTimeout');
            let timer: ReturnType<typeof setTimeout> | undefined;
            // Share one budget strictly below Rust's 500ms capture timeout across all
            // concurrent plugin snapshots so N plugins never accumulate N * 300ms.
            const deadline = new Promise<typeof snapshotTimeout>((resolve) => {
              timer = setTimeout(() => resolve(snapshotTimeout), 300);
            });
            try {
              const instances: Array<InstanceIdentity & { state: unknown }> = await Promise.all(
                activeEntries.map(async ({ entry, state }) => {
                  let snapshot: unknown = null;
                  if (state.activation.prepareReload) {
                    try {
                      const result = await Promise.race([
                        Promise.resolve().then(() => state.activation.prepareReload?.()),
                        deadline,
                      ]);
                      snapshot = result === snapshotTimeout ? null : (result ?? null);
                    } catch {
                      snapshot = null;
                    }
                  }
                  return { ...identityFor(entry), state: snapshot };
                }),
              );
              if (!alive) return;
              void shell
                .call('desktop.snapshotUiStateReply', { token, state: { instances } })
                .catch(() => undefined);
            } finally {
              if (timer !== undefined) clearTimeout(timer);
            }
          })();
        })
      : null;
  cleanup(() => {
    alive = false;
    snapshotOff?.();
    ++watchGeneration;
    entries().forEach((entry) => retire(entry, true));
    if (local) setDeployedDesktopCapabilities([]);
    const stream = subscription;
    subscription = undefined;
    if (stream) void stream.close().catch((reason) => console.error(reason));
  });
  void refresh();
  return manager;
}
export type Plugins = ReturnType<typeof createPlugins>;
