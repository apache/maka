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

import { cleanup, computed, signal } from 'nsh';
import type { Host } from './host';
import { invalidateUsageLimits } from './usageLimitsReading';
import { message, UiError } from './text';
import { canonicalValue, sameValue } from '../../../../plugins/shared/value';
import { providerVendorMode, requiresSubscriptionRiskAck } from './providerCatalog';
import { isLoopbackBaseUrl } from './dictationSettingsCore';
import { providerLabel } from './settingsLabels';
import type {
  CatalogModelReference,
  CatalogMutationResult,
  CodeLanguage,
  ConnectionVersionBasis,
  CredentialStatus,
  ModelOverride,
  ModelSelection,
  SettingsConnectionDetail,
  SettingsConnectionsRead,
  SettingsConnectionSummary,
  SettingsDefaultModel,
  SettingsModelChoice,
  SettingsProvider,
  SettingsProvidersPage,
  SettingsProviderSummary,
  SettingsModelLimitSettings,
  SettingsModelDefaults,
  ThinkingLevel,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { ServiceMethods } from '../../../../packages/plugin-sdk/src/generated/methods';

import {
  credentialBasis,
  settingsRejection as rejection,
  type SettingsOperations,
} from './settingsOperations';
import { createConnectionLogin, type LoginAction } from './connectionLoginState.ts';
import {
  findModelLimitConflicts,
  parseModelLimitStates,
  type ModelLimitKey,
} from './modelLimitInput';
import { readSettingsModels, settingsModelKey } from './settingsModels';

type Detail = Extract<SettingsConnectionDetail, { kind: 'ready' }>;
type ConnectionTestRunResult = ServiceMethods['settingsSetup']['testConnection']['output'];
type ConnectionTestProjection = Extract<ConnectionTestRunResult, { kind: 'committed' }>['test'];
type ConnectionTestRejectionReason = Extract<
  ConnectionTestRunResult,
  { kind: 'rejected' }
>['reason'];
type ConnectionEffectFailureClass = Extract<
  ConnectionTestProjection,
  { kind: 'failed' }
>['errorClass'];
export type ConnectionOrigin = 'connections' | 'providers';
export type ConnectionEditor = {
  instance: number;
  baseline: Detail | null;
  /** Which settings level opened a new-connection draft so Back returns there. */
  origin?: ConnectionOrigin;
  provider: SettingsProvider;
  name: string;
  slug: string;
  baseUrl: string;
  serverSideCompaction: boolean;
  requestCompression: boolean;
  enabled: boolean;
  enabledModelIds: string[];
  overlay: string;
  apiKey: string;
  useForDictation?: boolean;
};
function supportsServerSideCompaction(provider: SettingsProvider) {
  const schema = provider.descriptor.configurationSchema as {
    properties?: { serverSideCompaction?: { type?: string } };
  };
  return schema?.properties?.serverSideCompaction?.type === 'boolean';
}
function supportsRequestCompression(provider: SettingsProvider) {
  const schema = provider.descriptor.configurationSchema as {
    properties?: { requestCompression?: unknown };
  };
  return !!schema?.properties?.requestCompression;
}
function defaultRequestCompression(provider: SettingsProvider) {
  const defaults = provider.descriptor.configurationDefaults as Record<string, unknown> | null;
  return defaults?.requestCompression === 'zstd';
}
function readRequestCompression(
  configuration: Record<string, unknown> | null | undefined,
  provider: SettingsProvider,
) {
  const value = configuration?.requestCompression;
  if (value === 'zstd') return true;
  if (value === 'none') return false;
  return defaultRequestCompression(provider);
}
export type ConnectionAction = { editor: number; revision: number | null };
export type ModelAction = ConnectionAction & {
  modelId: string;
  originalId: string | null;
};
export type ConnectionTestAction = ConnectionAction & { modelId: string };
export type ConnectionModelTest =
  | { kind: 'testing' }
  | { kind: 'verified'; checkedAt: string; latencyMs: number }
  | {
      kind: 'failed';
      checkedAt: string;
      errorClass: ConnectionEffectFailureClass;
      statusCode: number | null;
    }
  | { kind: 'superseded' }
  | { kind: 'not_applicable' };
export type RemovalAction = ConnectionAction & {
  kind: 'connection' | 'key' | 'model';
  modelId: string | null;
};
export const modelLimitFields = [
  {
    key: 'contextWindow',
    label: 'Context window (tokens)',
    hint: 'Input and output capacity.',
  },
  {
    key: 'inputLimit',
    label: 'Input limit (tokens)',
  },
  {
    key: 'maxOutputTokens',
    label: 'Maximum output (tokens)',
  },
  {
    key: 'compactionThreshold',
    label: 'Compaction threshold (tokens)',
    hint: 'Automatically compact when context reaches this size.',
  },
] as const;
export type ModelEditor = {
  catalogModel: CatalogModelReference | null;
  limits: Record<(typeof modelLimitFields)[number]['key'], string>;
  codeMode: boolean | null;
  codeModeLanguage: CodeLanguage | null;
  applyPatch: boolean | null;
  originalId: string | null;
  id: string;
  label: string;
  thinkingLevels: ThinkingLevel[] | null;
  defaultThinkingLevel: ThinkingLevel | null;
  defaults: SettingsModelDefaults | null;
  effective: {
    thinkingLevels: ThinkingLevel[];
    defaultThinkingLevel: ThinkingLevel | null;
    limits: SettingsModelLimitSettings | null;
  } | null;
};
export type SettingsPage = 'connections' | 'providers' | 'connection' | 'advanced' | 'model';
export type ModelSettingsSnapshot = {
  page: SettingsPage;
  connections: SettingsConnectionSummary[];
  providers: SettingsProviderSummary[];
  connectionQuery: string;
  providerQuery: string;
  modelQuery: string;
  revision: number | null;
  defaultTarget: { connectionId: string; modelId: string } | null;
  next: number | null;
  providerNext: number | null;
  editor: ConnectionEditor | null;
  model: ModelEditor | null;
  credential: CredentialStatus | null;
  discovery: 'idle' | 'ready' | 'failed';
  confirmation: 'connection' | 'key' | 'model' | null;
  selectedExternal?: string | null;
  initialModel: ModelSelection | null;
};
export const thinkingLevels: ThinkingLevel[] = [
  'off',
  'minimal',
  'low',
  'medium',
  'high',
  'xhigh',
  'max',
  'ultra',
];
const pretty = (value: unknown) => JSON.stringify(value ?? null, null, 2);
const searchTerms = (query: string) => query.trim().toLowerCase().split(/\s+/).filter(Boolean);
const matches = (text: string, terms: string[]) => terms.every((term) => text.includes(term));
const basis = (detail: Detail): ConnectionVersionBasis => ({
  connectionId: detail.target.connectionId,
  revision: detail.target.revision,
});
const fields = (detail: Detail, provider: SettingsProvider) => ({
  name: detail.name,
  slug: detail.target.slug,
  enabled: detail.enabled,
  enabledModelIds: [...detail.editing!.enabledModelIds],
  baseUrl:
    typeof detail.target.configuration.baseUrl === 'string'
      ? detail.target.configuration.baseUrl
      : '',
  serverSideCompaction: detail.target.configuration.serverSideCompaction === true,
  requestCompression: readRequestCompression(detail.target.configuration, provider),
  overlay: pretty(detail.editing!.requestBodyOverlay),
});
const sameModelSet = (left: readonly string[], right: readonly string[]) => {
  const a = new Set(left);
  const b = new Set(right);
  if (a.size !== b.size) return false;
  for (const id of a) if (!b.has(id)) return false;
  return true;
};
function overlay(text: string): Record<string, unknown> | null {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    throw new UiError('Advanced request JSON must be valid JSON.');
  }
  if (value !== null && (typeof value !== 'object' || Array.isArray(value)))
    throw new UiError('Advanced request JSON must be an object or null.');
  return value as Record<string, unknown> | null;
}

export { readSettingsModels, settingsModelKey };

export function createModelSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  initialModel?: ModelSelection,
  restored?: ModelSettingsSnapshot,
  connectionSaved?: (id: string) => boolean | void,
  enableDictation?: (id: string) => Promise<void>,
) {
  const { busy, error, notice, pending, pendingKnown, report, mutate, run } = operations;
  // Snapshots from before the models list joined the connection page name it 'models'.
  const page = signal<SettingsPage>(
    (restored?.page as string) === 'models' ? 'connection' : (restored?.page ?? 'connections'),
  );
  const connections = signal<SettingsConnectionSummary[]>(restored?.connections ?? []);
  const providers = signal<SettingsProviderSummary[]>(restored?.providers ?? []);
  const connectionQuery = signal(restored?.connectionQuery ?? '');
  const providerQuery = signal(restored?.providerQuery ?? '');
  const modelQuery = signal(restored?.modelQuery ?? '');
  const openingProvider = signal<SettingsProviderSummary['identity'] | null>(null);
  const selectedProvider = signal<SettingsProviderSummary['identity'] | null>(null);
  const selectedExternal = signal<string | null>(restored?.selectedExternal ?? null);
  const failedProvider = signal<SettingsProviderSummary['identity'] | null>(null);
  const revision = signal<number | null>(restored?.revision ?? null);
  const defaultTarget = signal<{
    connectionId: string;
    modelId: string;
  } | null>(restored?.defaultTarget ?? null);
  const defaultModel = signal<SettingsDefaultModel | null>(null);
  const modelChoices = signal<SettingsModelChoice[]>([]);
  const next = signal<number | null>(restored?.next ?? null);
  const providerNext = signal<number | null>(restored?.providerNext ?? null);
  const editor = signal<ConnectionEditor | null>(restored?.editor ?? null);
  const model = signal<ModelEditor | null>(restored?.model ?? null);
  const modelLoading = signal(false);
  const credential = signal<CredentialStatus | null>(restored?.credential ?? null);
  const loading = signal(false);
  const connectionsFailed = signal(false);
  const discovery = signal<'idle' | 'fetching' | 'ready' | 'failed'>(restored?.discovery ?? 'idle');
  const connectionModelTests = signal<
    Record<string, { scope: string; state: ConnectionModelTest }>
  >({});
  const confirmation = signal<'connection' | 'key' | 'model' | null>(
    restored?.confirmation ?? null,
  );
  const signInConfirmation = signal<{ editor: number; method: string } | null>(null);
  const discardTarget = signal<'connection' | 'model' | null>(null);
  const connectionIndex = computed(() =>
    connections().map((item) => ({
      item,
      text: [
        item.name,
        item.slug,
        item.basis.connectionId,
        item.provider.name,
        item.provider.packageId,
        item.provider.entryId,
      ]
        .join('\n')
        .toLowerCase(),
    })),
  );
  const providerIndex = computed(() =>
    providers().map((item) => ({
      item,
      text: [
        item.label,
        providerLabel(item.label),
        item.identity.name,
        item.identity.packageId,
        item.identity.entryId,
      ]
        .join('\n')
        .toLowerCase(),
    })),
  );
  const emptyIds: string[] = [];
  const editing = computed(() => editor()?.baseline?.editing);
  const draftEnabledIds = (form: ConnectionEditor | null) =>
    form?.enabledModelIds ?? form?.baseline?.editing?.enabledModelIds ?? emptyIds;
  const draftEnabledModelIds = computed(() => draftEnabledIds(editor()));
  const enabledModels = computed(() => new Set(draftEnabledModelIds()));
  const connectionModelTestKey = (connectionId: string, modelId: string | null) =>
    `${connectionId}\u0000${modelId ?? '*'}`;
  const connectionTestScope = () => {
    const detail = editor()?.baseline;
    if (!detail) return '';
    const status = credential();
    const facts = detail.editing;
    return canonicalValue([
      detail.target.connectionId,
      detail.target.provider,
      detail.target.configuration,
      detail.enabled,
      facts?.enabledModelIds ?? [],
      facts?.discoveredModelIds ?? [],
      facts?.modelOverrides ?? null,
      facts?.requestBodyOverlay ?? null,
      status?.configured ?? false,
      status?.credentialId ?? null,
      status?.revision ?? null,
    ]);
  };
  const modelTest = (connectionId: string, modelId: string) => {
    const cached = connectionModelTests()[connectionModelTestKey(connectionId, modelId)];
    return cached?.scope === connectionTestScope() ? cached.state : undefined;
  };
  const representativeTest = (connectionId: string) => {
    const cached = connectionModelTests()[connectionModelTestKey(connectionId, null)];
    return cached?.scope === connectionTestScope() ? cached.state : undefined;
  };
  const setModelTest = (
    connectionId: string,
    modelId: string | null,
    state: ConnectionModelTest | null,
    scope: string,
  ) => {
    const key = connectionModelTestKey(connectionId, modelId);
    const prefix = `${connectionId}\u0000`;
    const next = { ...connectionModelTests() };
    for (const [entryKey, cached] of Object.entries(next)) {
      if (entryKey.startsWith(prefix) && cached.scope !== scope) delete next[entryKey];
    }
    if (state) next[key] = { scope, state };
    else delete next[key];
    connectionModelTests.set(next);
  };
  const clearModelTestsOnScopeChange = (previousScope: string) => {
    if (connectionTestScope() !== previousScope) connectionModelTests.set({});
  };
  const clearModelTest = (connectionId: string, modelId: string | null, scope: string) => {
    const key = connectionModelTestKey(connectionId, modelId);
    if (connectionModelTests()[key]?.scope !== scope) return;
    const next = { ...connectionModelTests() };
    delete next[key];
    connectionModelTests.set(next);
  };
  const knownModelIds = computed(() => {
    const facts = editing();
    return new Set([
      ...(facts?.discoveredModelIds ?? []),
      ...(facts?.enabledModelIds ?? []),
      ...Object.keys(facts?.modelOverrides ?? {}),
    ]);
  });
  const modelProvider = computed(() =>
    [editor()?.provider.descriptor.label ?? '', editor()?.provider.identity.name ?? ''].join('\n'),
  );
  const modelIndex = computed(() => {
    const facts = editing();
    return [...knownModelIds()].map((id) => ({
      id,
      text: [id, facts?.modelOverrides?.[id]?.displayName ?? '', modelProvider()]
        .join('\n')
        .toLowerCase(),
    }));
  });
  const enabledModelCount = computed(() => {
    const enabled = enabledModels();
    return modelIndex().filter(({ id }) => enabled.has(id)).length;
  });
  const filteredConnections = computed(() => {
    const terms = searchTerms(connectionQuery());
    return connectionIndex()
      .filter(({ text }) => matches(text, terms))
      .map(({ item }) => item);
  });
  const filteredProviders = computed(() => {
    const terms = searchTerms(providerQuery());
    return providerIndex()
      .filter(({ text }) => matches(text, terms))
      .map(({ item }) => item);
  });
  const filteredModels = computed(() => {
    const terms = searchTerms(modelQuery());
    return modelIndex()
      .filter(({ text }) => matches(text, terms))
      .map(({ id }) => id);
  });
  let alive = true;
  let read = 0;
  let openGen = 0;
  let shortlistRead = 0;
  let modelRead = 0;
  let editorInstance = restored?.editor?.instance ?? 0;
  let pendingInitialModel = restored?.initialModel ?? (restored ? null : (initialModel ?? null));
  let leaving: (() => void) | null = null;
  cleanup(() => {
    alive = false;
    read += 1;
    openGen += 1;
    shortlistRead += 1;
    editor.set(null);
  });
  const actionEditor = computed(() => editor()?.instance ?? null);
  const actionRevision = computed(() => editor()?.baseline?.target.revision ?? null);
  const action = (): ConnectionAction => ({
    editor: actionEditor()!,
    revision: actionRevision(),
  });
  const current = (request: ConnectionAction) =>
    alive &&
    active() &&
    editor()?.instance === request.editor &&
    (editor()?.baseline?.target.revision ?? null) === request.revision;
  const modelAction = (): ModelAction => ({
    ...action(),
    modelId: model()!.id,
    originalId: model()!.originalId,
  });
  const currentModel = (request: ModelAction) =>
    current(request) &&
    model()?.id === request.modelId &&
    model()?.originalId === request.originalId;
  const cancelRead = () => {
    read += 1;
    openGen += 1;
    shortlistRead += 1;
    modelRead += 1;
    loading.set(false);
    modelLoading.set(false);
    openingProvider.set(null);
  };
  const loadConnections = async (more = false) => {
    if (!alive || !active() || loading() || openingProvider() !== null || (more && next() === null))
      return;
    const generation = ++read;
    const extent = more
      ? connections().length + 16
      : page() === 'connections'
        ? Math.max(16, connections().length)
        : 16;
    loading.set(true);
    connectionsFailed.set(false);
    error.set('');
    try {
      let rows = more ? connections() : [];
      let cursor = more ? next() : null;
      let version = revision();
      for (;;) {
        let request: SettingsConnectionsRead = { kind: 'start' };
        if (cursor !== null) {
          if (version === null) throw new UiError('The connection catalog revision is missing.');
          request = { kind: 'continue', revision: version, offset: cursor };
        }
        const result = await host.query('settings', 'connections', request);
        if (!alive || !active() || generation !== read) return;
        if (result.kind === 'changed') {
          rows = [];
          cursor = null;
          version = null;
          continue;
        }
        if (cursor !== null && result.next !== null && result.next <= cursor)
          throw new UiError('The connection catalog did not advance.');
        rows = [...rows, ...result.connections];
        cursor = result.next;
        version = result.revision;
        connections.set(rows);
        revision.set(version);
        next.set(cursor);
        defaultTarget.set(result.defaultTarget);
        if (
          cursor !== null &&
          ((page() === 'connections' && connectionQuery().trim()) || rows.length < extent)
        )
          continue;
        break;
      }
      if (!more) {
        await Promise.all([
          loadModelChoices(generation),
          rows.length === 0 ? loadShortlist() : Promise.resolve(),
        ]);
      }
    } catch (reason) {
      if (alive && generation === read) {
        connectionsFailed.set(true);
        report(reason);
      }
    } finally {
      if (alive && generation === read) loading.set(false);
    }
  };
  const loadModelChoices = async (generation: number) => {
    const catalog = await readSettingsModels(host, () => alive && active() && generation === read);
    if (catalog && alive && active() && generation === read) {
      modelChoices.set(catalog.choices);
      defaultModel.set(catalog.defaultModel);
    }
  };
  const loadShortlist = async () => {
    const ok = () => alive && active() && page() === 'connections' && !connections().length;
    if (!ok() || (providers().length > 0 && providerNext() === null)) return;
    const gen = ++shortlistRead;
    try {
      const rows: SettingsProviderSummary[] = [];
      for (let offset: number | null = 0; offset !== null; ) {
        const res: SettingsProvidersPage = await host.query('settings', 'providers', { offset });
        if (!ok() || gen !== shortlistRead || (res.next !== null && res.next <= offset)) return;
        rows.push(...res.providers);
        offset = res.next;
      }
      providers.set(rows);
      providerNext.set(null);
    } catch {}
  };
  const loadProviders = async (more = false) => {
    const start = more ? providerNext() : 0;
    if (!alive || !active() || loading() || openingProvider()) return;
    if (start === null || page() !== 'providers') return;
    let offset = start;
    const generation = ++read;
    loading.set(true);
    error.set('');
    failedProvider.set(null);
    try {
      let rows = more ? providers() : [];
      for (;;) {
        const result: SettingsProvidersPage = await host.query('settings', 'providers', { offset });
        if (!alive || !active() || generation !== read) return;
        if (result.next !== null && result.next <= offset)
          throw new UiError('The provider catalog did not advance.');
        rows = [...rows, ...result.providers];
        providers.set(rows);
        providerNext.set(result.next);
        if (result.next === null || !providerQuery().trim()) break;
        offset = result.next;
      }
    } catch (reason) {
      if (generation === read) report(reason);
    } finally {
      if (alive && generation === read) loading.set(false);
    }
  };
  const searchConnections = (text: string) => {
    if (!alive || !active() || page() !== 'connections') return;
    connectionQuery.set(text);
    if (text.trim() && next() !== null) void loadConnections(true);
  };
  const searchProviders = (text: string) => {
    if (!alive || !active() || page() !== 'providers') return;
    providerQuery.set(text);
    if (text.trim() && providerNext() !== null) void loadProviders(true);
  };
  const newConnection = () => {
    if (busy()) return;
    editor.set(null);
    providerQuery.set('');
    selectedProvider.set(null);
    selectedExternal.set(null);
    discovery.set('idle');
    model.set(null);
    modelQuery.set('');
    error.set('');
    notice.set('');
    confirmation.set(null);
    cancelRead();
    page.set('providers');
    void loadProviders();
  };
  const suggestedSlug = (identity: SettingsProviderSummary['identity']) => {
    const base =
      identity.name
        .toLowerCase()
        .replace(/[^a-z0-9_-]+/g, '-')
        .replace(/^-+|-+$/g, '') || 'connection';
    const used = new Set(connections().map((connection) => connection.slug));
    let slug = base;
    for (let suffix = 2; used.has(slug); suffix++) slug = `${base}-${suffix}`;
    return slug;
  };
  const hasApiKeyAuth = (p: SettingsProvider) =>
    p.descriptor.authentication.some((m) => m.id === 'api-key' && !m.interactive);
  const hasKey = (f: ConnectionEditor) => !!f.apiKey && hasApiKeyAuth(f.provider);
  const assertSupportedProvider = (p: SettingsProvider) => {
    const d = p.descriptor;
    if (d.anonymous || hasApiKeyAuth(p) || d.authentication.some((m) => m.interactive)) return;
    throw new UiError(
      'This provider does not offer an API key or interactive sign-in supported here.',
    );
  };
  const chooseProvider = async (
    identity: SettingsProviderSummary['identity'],
    origin?: ConnectionOrigin,
    externalRuntime?: string | null,
  ) => {
    const fromProviders = page() === 'providers';
    if (!alive || !active() || busy() || openingProvider()) return;
    if (!fromProviders && page() !== 'connections') return;
    selectedProvider.set(identity);
    openingProvider.set(identity);
    const generation = ++read;
    const og = ++openGen;
    shortlistRead += 1;
    if (fromProviders) loading.set(true);
    error.set('');
    failedProvider.set(null);
    try {
      const provider: SettingsProvider = await host.query('authentication', 'provider', identity);
      if (!alive || !active() || generation !== read) return;
      assertSupportedProvider(provider);
      const configuration = provider.descriptor.configurationDefaults as Record<
        string,
        unknown
      > | null;
      const slug = suggestedSlug(provider.identity);
      editor.set({
        instance: ++editorInstance,
        baseline: null,
        origin: origin ?? (fromProviders ? 'providers' : 'connections'),
        provider,
        name: providerLabel(provider.descriptor.label),
        slug,
        enabled: true,
        enabledModelIds: [],
        overlay: 'null',
        apiKey: '',
        baseUrl: typeof configuration?.baseUrl === 'string' ? configuration.baseUrl : '',
        serverSideCompaction: configuration?.serverSideCompaction === true,
        requestCompression: readRequestCompression(configuration, provider),
      });
      credential.set(null);
      discovery.set('idle');
      signInConfirmation.set(null);
      selectedExternal.set(externalRuntime ?? null);
      page.set('connection');
    } catch (reason) {
      if (generation === read) {
        if (fromProviders) failedProvider.set(identity);
        report(reason);
      }
    } finally {
      if (alive && fromProviders && generation === read) loading.set(false);
      if (alive && og === openGen) openingProvider.set(null);
    }
  };
  const chooseProviderVariant = async (identity: SettingsProviderSummary['identity']) => {
    const cur = editor();
    if (!alive || !active() || busy() || openingProvider() || page() !== 'connection') return;
    if (!cur || cur.baseline || sameValue(cur.provider.identity, identity)) return;
    const gen = ++read;
    const og = ++openGen;
    selectedProvider.set(identity);
    openingProvider.set(identity);
    error.set('');
    try {
      const p: SettingsProvider = await host.query('authentication', 'provider', identity);
      const lat = editor();
      if (!alive || !active() || gen !== read || lat?.baseline || lat?.instance !== cur.instance)
        return;
      assertSupportedProvider(p);
      const cfg = (x: SettingsProvider) =>
        x.descriptor.configurationDefaults as Record<string, unknown> | null;
      const [pc, nc] = [cfg(lat.provider), cfg(p)];
      const url = (c: Record<string, unknown> | null) =>
        typeof c?.baseUrl === 'string' ? c.baseUrl : '';
      const swap = <T>(v: T, o: T, n: T) => (v === o ? n : v);
      const resetUrl =
        requiresSubscriptionRiskAck(p.identity) || providerVendorMode(p.identity) === 'method';
      const [pl, nl] = [
        providerLabel(lat.provider.descriptor.label),
        providerLabel(p.descriptor.label),
      ];
      const [pz, nz] = [readRequestCompression(pc, lat.provider), readRequestCompression(nc, p)];
      const [ps, ns] = [pc?.serverSideCompaction === true, nc?.serverSideCompaction === true];
      editor.set({
        ...lat,
        provider: p,
        apiKey: hasApiKeyAuth(p) ? lat.apiKey : '',
        name: swap(lat.name, pl, nl),
        slug: swap(lat.slug, suggestedSlug(lat.provider.identity), suggestedSlug(p.identity)),
        baseUrl: resetUrl ? url(nc) : swap(lat.baseUrl, url(pc), url(nc)),
        serverSideCompaction: swap(lat.serverSideCompaction, ps, ns),
        requestCompression: swap(lat.requestCompression, pz, nz),
      });
      signInConfirmation.set(null);
    } catch (reason) {
      if (gen === read) report(reason);
    } finally {
      if (alive && og === openGen) openingProvider.set(null);
    }
  };
  const readDetail = async (
    target: { connectionId: string; revision?: number },
    afterCredential = false,
  ) => {
    let detail: SettingsConnectionDetail = await host.query('settings', 'connection', {
      ...target,
      includeEditingFacts: true,
    });
    if (
      afterCredential &&
      detail.kind === 'stale' &&
      detail.actual?.connectionId === target.connectionId
    ) {
      detail = await host.query('settings', 'connection', {
        ...detail.actual,
        includeEditingFacts: true,
      });
    }
    if (detail.kind !== 'ready') throw rejection({ kind: 'connection_stale' });
    if (!detail.editing) throw new UiError('Could not load this connection for editing.');
    return detail;
  };
  const readCredential = async (detail: Detail) => {
    const result = await host.query('settings', 'credentialStatus', {
      locator: {
        scope: 'connection',
        connectionId: detail.target.connectionId,
        kind: 'provider',
      },
    });
    if (result.kind !== 'status') throw new UiError('This connection is no longer available.');
    return result.status as CredentialStatus;
  };
  const setUsageAccessKey = async (
    request: ConnectionAction,
    status: CredentialStatus,
    key: { accessKeyId: string; secretAccessKey: string; teamId?: string } | null,
  ): Promise<CredentialStatus | null> => {
    if (!current(request)) return null;
    let updated: CredentialStatus | null = null;
    await run(async () => {
      const form = editor();
      if (!form?.baseline) return;
      const expected = form.baseline.target;
      const credential = credentialBasis(status);
      if (!key && !credential) return;
      const result = key
        ? await mutate(
            'settings',
            'saveUsageCredential',
            {
              expected,
              expectedCredential: credential,
            },
            JSON.stringify(key),
          )
        : await mutate('settings', 'deleteCredential', {
            expected: credential,
            expectedConnection: expected,
          });
      if (result.kind !== 'committed') throw rejection(result);
      invalidateUsageLimits(host, { kind: 'connection', connectionId: expected.connectionId });
      updated = result.status;
    });
    return updated;
  };
  const openConnection = async (target: { connectionId: string; revision?: number }) => {
    if (!alive || !active() || busy() || openingProvider() || page() !== 'connections') return;
    const previousScope = connectionTestScope();
    const generation = ++read;
    loading.set(true);
    error.set('');
    notice.set('');
    editor.set(null);
    discovery.set('idle');
    model.set(null);
    modelQuery.set('');
    page.set('connections');
    try {
      const detail = await readDetail(target);
      const [provider, status] = await Promise.all([
        host.query('authentication', 'provider', detail.target.provider),
        readCredential(detail),
      ]);
      if (!alive || !active() || generation !== read) return;
      editor.set({
        instance: ++editorInstance,
        baseline: detail,
        provider,
        ...fields(detail, provider),
        apiKey: '',
      });
      credential.set(status);
      clearModelTestsOnScopeChange(previousScope);
      model.set(null);
      confirmation.set(null);
      selectedExternal.set(null);
      page.set('connection');
    } catch (reason) {
      if (generation === read) report(reason);
    } finally {
      if (alive && generation === read) loading.set(false);
    }
  };
  const edit = (field: 'name' | 'slug' | 'baseUrl' | 'overlay' | 'apiKey', text: string) => {
    const current = editor();
    if (!current || busy()) return;
    editor.set({ ...current, [field]: text });
  };
  const configuration = (form: ConnectionEditor) => {
    const value = {
      ...(form.baseline?.target.configuration ??
        (form.provider.descriptor.configurationDefaults as Record<string, unknown>)),
    };
    if ('baseUrl' in value || form.baseUrl) value.baseUrl = form.baseUrl;
    if (
      supportsServerSideCompaction(form.provider) &&
      (form.serverSideCompaction || 'serverSideCompaction' in value)
    )
      value.serverSideCompaction = form.serverSideCompaction;
    if (supportsRequestCompression(form.provider)) {
      const compression = form.requestCompression ? 'zstd' : 'none';
      const defaultCompression = defaultRequestCompression(form.provider) ? 'zstd' : 'none';
      if (compression !== defaultCompression || 'requestCompression' in value)
        value.requestCompression = compression;
    }
    return value;
  };
  const offersDictation = () => {
    const form = editor();
    const provider = form?.provider.identity;
    return (
      !!enableDictation &&
      !!form?.enabled &&
      provider?.name === 'deepseek' &&
      provider.packageId === 'maka.providers' &&
      provider.entryId === provider.packageId &&
      provider.scope === 'profile' &&
      ['https://api.deepseek.com', 'https://api.deepseek.com/v1'].includes(
        form.baseUrl.trim().replace(/\/+$/, ''),
      ) &&
      (!form.baseline || !!form.apiKey || !!form.useForDictation)
    );
  };
  const connectionFieldsDirty = () => {
    const form = editor();
    if (!form?.baseline) return !!form;
    try {
      return (
        hasKey(form) ||
        (offersDictation() && !!form.useForDictation) ||
        form.name !== form.baseline.name ||
        form.enabled !== form.baseline.enabled ||
        !sameValue(configuration(form), form.baseline.target.configuration) ||
        !sameValue(overlay(form.overlay), form.baseline.editing!.requestBodyOverlay)
      );
    } catch {
      return true;
    }
  };
  const modelsDirty = () => {
    const form = editor();
    if (!form?.baseline?.editing) return false;
    return !sameModelSet(draftEnabledIds(form), form.baseline.editing.enabledModelIds);
  };
  const dirty = () => connectionFieldsDirty() || modelsDirty();
  const adopt = async (
    target: ConnectionVersionBasis,
    captured: number,
    key: 'unchanged' | 'committed' | 'refresh' = 'refresh',
  ) => {
    const previousScope = connectionTestScope();
    let detail: Detail;
    try {
      detail = await readDetail(target, key === 'committed');
    } catch (reason) {
      if (alive && editor()?.instance === captured) {
        editor.set(null);
        model.set(null);
        page.set('connections');
        notice.set(
          message(
            'Changes saved, but the connection could not be reloaded. Reopen it to make further changes.',
          ),
        );
      }
      throw reason;
    }
    if (!alive || editor()?.instance !== captured) return null;
    // Advance the basis before the independent credential stage. A key failure
    // must retry this existing connection, never create another one.
    editor.set({ ...editor()!, baseline: detail, ...fields(detail, editor()!.provider) });
    clearModelTestsOnScopeChange(previousScope);
    if (key !== 'unchanged') {
      const editorScope = connectionTestScope();
      const status = await readCredential(detail);
      if (!alive || editor()?.instance !== captured) return null;
      credential.set(status);
      clearModelTestsOnScopeChange(editorScope);
    }
    return detail;
  };
  const projectionSummary = (test: ConnectionTestProjection) =>
    test.kind === 'verified'
      ? { status: 'verified' as const, checkedAt: test.checkedAt }
      : {
          status: test.errorClass === 'auth' ? ('needs_reauth' as const) : ('error' as const),
          checkedAt: test.checkedAt,
          errorClass: test.errorClass,
        };
  const rejectedTestMessage = (reason: ConnectionTestRejectionReason) => {
    if (reason === 'no_enabled_model') return message('No enabled model was available to test.');
    if (reason === 'connection_not_found')
      return message('The selected connection was removed. Choose another connection.');
    if (reason === 'connection_disabled')
      return message(
        'The selected connection is disabled. Re-enable it in Models or choose another.',
      );
    return message('The connection could not be tested. Reload it and try again.');
  };
  /** Diagnostic probe; completion never rolls back the saved configuration. */
  const testModelInline = async (
    connectionId: string,
    modelId: string | null,
    instance: number,
  ) => {
    const form = editor();
    if (
      !alive ||
      !form?.baseline ||
      form.instance !== instance ||
      form.baseline.target.connectionId !== connectionId
    )
      return;
    const scope = connectionTestScope();
    const capturedRevision = form.baseline.target.revision;
    const replyIsCurrent = () =>
      alive &&
      editor()?.instance === instance &&
      editor()?.baseline?.target.connectionId === connectionId &&
      editor()?.baseline?.target.revision === capturedRevision &&
      connectionTestScope() === scope;
    setModelTest(connectionId, modelId, { kind: 'testing' }, scope);
    let result: ConnectionTestRunResult;
    try {
      result = await mutate('setup', 'testConnection', { connectionId, modelId });
    } catch {
      if (!replyIsCurrent()) {
        clearModelTest(connectionId, modelId, scope);
        return;
      }
      setModelTest(
        connectionId,
        modelId,
        {
          kind: 'failed',
          checkedAt: new Date().toISOString(),
          errorClass: 'unknown',
          statusCode: null,
        },
        scope,
      );
      return;
    }
    if (!alive || editor()?.instance !== instance) return;
    if (result.kind === 'committed') {
      if (!replyIsCurrent()) {
        clearModelTest(connectionId, modelId, scope);
        return;
      }
      const representative = modelId === null;
      const testedModelId = result.test.modelId ?? modelId;
      const state: ConnectionModelTest =
        result.test.kind === 'verified'
          ? {
              kind: 'verified',
              checkedAt: result.test.checkedAt,
              latencyMs: result.test.latencyMs,
            }
          : {
              kind: 'failed',
              checkedAt: result.test.checkedAt,
              errorClass: result.test.errorClass,
              statusCode: result.test.statusCode,
            };
      setModelTest(connectionId, testedModelId, state, scope);
      if (representative) setModelTest(connectionId, null, state, scope);
      const current = editor();
      if (current?.baseline?.target.connectionId === connectionId) {
        editor.set({
          ...current,
          baseline: {
            ...current.baseline,
            target: { ...current.baseline.target, revision: result.connection.revision },
            editing: current.baseline.editing
              ? { ...current.baseline.editing, lastTest: projectionSummary(result.test) }
              : current.baseline.editing,
          },
        });
      }
      revision.set(result.catalogRevision);
      connections.set(
        connections().map((connection) =>
          connection.basis.connectionId === connectionId
            ? { ...connection, basis: result.connection }
            : connection,
        ),
      );
      return;
    }
    if (result.kind === 'superseded') {
      clearModelTest(connectionId, modelId, scope);
      const reportSuperseded = () => {
        if (alive && editor()?.instance === instance)
          setModelTest(connectionId, modelId, { kind: 'superseded' }, connectionTestScope());
      };
      try {
        const latest = await readDetail({ connectionId }, true);
        if (alive && editor()?.instance === instance) {
          const previousScope = connectionTestScope();
          editor.set({
            ...editor()!,
            baseline: latest,
            ...fields(latest, editor()!.provider),
          });
          clearModelTestsOnScopeChange(previousScope);
          reportSuperseded();
          await loadConnections();
        }
      } catch {
        reportSuperseded();
      }
      return;
    }
    if (!replyIsCurrent()) {
      clearModelTest(connectionId, modelId, scope);
      return;
    }
    setModelTest(connectionId, modelId, { kind: 'not_applicable' }, scope);
    notice.set(rejectedTestMessage(result.reason));
  };

  const testModel = (request: ConnectionTestAction) => {
    if (!current(request) || busy() || dirty()) return;
    const form = editor();
    if (!form?.baseline) return;
    return run(() =>
      testModelInline(form.baseline!.target.connectionId, request.modelId, form.instance),
    );
  };

  const saveConnection = (request: ConnectionAction) => {
    if (!current(request)) return;
    return run(async () => {
      const form = editor();
      if (!form) return;
      const apiKey = hasKey(form) ? form.apiKey : '';
      const credentialSatisfied = (f: ConnectionEditor) =>
        Boolean(credential()?.configured) ||
        Boolean(f.provider.descriptor.anonymous) ||
        isLoopbackBaseUrl(f.baseUrl);
      const useForDictation = offersDictation() && form.useForDictation;
      if (useForDictation && !apiKey.trim() && !credentialSatisfied(form))
        throw new UiError('Enter an API key to enable dictation.');
      if (!form.name.trim()) throw new UiError('Enter a connection name.');
      const body = overlay(form.overlay);
      const config = configuration(form);
      const refreshModels =
        !form.baseline || !!apiKey || !sameValue(config, form.baseline.target.configuration);
      let result: CatalogMutationResult | null = null;
      const original = form.baseline;
      let connectionFieldsChanged = !original || !!apiKey;
      const expectedCredential = credentialBasis(credential());
      if (!original) {
        if (!/^[a-z0-9]+(?:[-_][a-z0-9]+)*$/.test(form.slug))
          throw new UiError(
            'Use lowercase letters, numbers, dashes or underscores for the connection ID.',
          );
        if (revision() === null)
          throw new UiError('Refresh the connection catalog before creating a connection.');
        result = await mutate('settings', 'create', {
          expectedCatalogRevision: revision(),
          connection: {
            slug: form.slug,
            name: form.name,
            provider: form.provider.identity,
            configuration: config,
            enabled: form.enabled,
            enabledModelIds: [],
            ...(body === null ? {} : { requestBodyOverlay: body }),
          },
        });
      } else {
        const facts = original.editing!;
        const changes: Record<string, unknown> = {};
        if (form.name !== original.name) changes.name = form.name;
        if (form.enabled !== original.enabled) changes.enabled = form.enabled;
        if (!sameValue(config, original.target.configuration)) {
          changes.configuration = config;
          // A provider configuration change resets discovery in Host. Preserve the
          // explicit per-model choices from the exact editing baseline.
          changes.modelOverrides = facts.modelOverrides;
        }
        if (!sameValue(body, facts.requestBodyOverlay)) changes.requestBodyOverlay = body;
        connectionFieldsChanged = !!apiKey || Object.keys(changes).length > 0;
        const nextEnabledIds = draftEnabledIds(form);
        if (!sameModelSet(nextEnabledIds, facts.enabledModelIds)) {
          changes.enabledModelIds = nextEnabledIds;
          const nextEnabled = new Set(nextEnabledIds);
          const discovered = new Set(facts.discoveredModelIds);
          const baseOverrides: Record<string, ModelOverride | undefined> =
            (changes.modelOverrides as Record<string, ModelOverride | undefined> | undefined) ??
            facts.modelOverrides ??
            {};
          let preservedOverrides: Record<string, ModelOverride | undefined> | null = null;
          for (const id of facts.enabledModelIds) {
            if (!nextEnabled.has(id) && !discovered.has(id) && !baseOverrides[id]) {
              if (!preservedOverrides) preservedOverrides = { ...baseOverrides };
              preservedOverrides[id] = {};
            }
          }
          if (preservedOverrides) changes.modelOverrides = preservedOverrides;
        }
        if (Object.keys(changes).length)
          result = await mutate('settings', 'update', {
            expected: basis(original),
            changes,
          });
      }
      let detail = original;
      if (result) {
        if (result.kind !== 'committed' || !result.connection) throw rejection(result);
        detail = await adopt(
          result.connection,
          form.instance,
          apiKey || !connectionFieldsChanged ? 'unchanged' : 'refresh',
        );
        if (!detail) return;
        notice.set(
          message(connectionFieldsChanged ? 'Connection saved.' : 'Model selection saved.'),
        );
      }
      if (apiKey) {
        if (!alive || editor()?.instance !== form.instance) return;
        if (!detail) throw new UiError('Save the connection before saving its API key.');
        if (alive) notice.set(message('Connection saved; saving API key…'));
        const saved = await mutate(
          'settings',
          'saveCredential',
          {
            expected: detail.target,
            expectedCredential,
          },
          apiKey,
        );
        if (saved.kind !== 'saved') throw rejection(saved);
        invalidateUsageLimits(host, {
          kind: 'connection',
          connectionId: detail.target.connectionId,
        });
        if (!alive || editor()?.instance !== form.instance) return;
        editor.set({ ...editor()!, apiKey: '' });
        // Reauthentication advances the connection revision independently.
        // Read the actual new basis; never guess a revision or reuse the old one.
        if (!(await adopt(basis(detail), form.instance, 'committed'))) return;
        notice.set(message('Connection and API key saved.'));
      } else if (alive && !result) notice.set(message('No connection changes.'));
      if (useForDictation && enableDictation && detail && credentialSatisfied(form)) {
        await enableDictation(detail.target.connectionId);
        if (!alive || editor()?.instance !== form.instance) return;
        editor.set({ ...editor()!, useForDictation: false });
        notice.set(message('Connection saved and dictation enabled.'));
      }
      if (
        connectionSaved &&
        detail &&
        credentialSatisfied(form) &&
        connectionSaved(detail.target.connectionId) !== false
      ) {
        return;
      }
      await loadConnections();
      if (refreshModels) await discoverSavedConnection(form.instance);
    });
  };
  const login = createConnectionLogin(host, operations, {
    accepts(request: LoginAction) {
      const form = editor();
      return !!(
        form?.baseline &&
        current({
          editor: request.editor,
          revision: request.input.expected.revision,
        }) &&
        form.baseline.target.connectionId === request.input.expected.connectionId &&
        sameValue(credentialBasis(credential()), request.input.expectedCredential) &&
        form.provider.descriptor.authentication.some(
          (method) => method.interactive && method.id === request.input.method,
        ) &&
        !dirty()
      );
    },
    async saved(request, result) {
      const target = request.input.expected;
      if (
        result.connection.connectionId !== target.connectionId ||
        result.connection.slug !== target.slug ||
        !sameValue(result.connection.provider, target.provider)
      )
        throw new UiError(
          'The sign-in receipt refers to another connection. Reload before continuing.',
        );
      if (
        !alive ||
        editor()?.instance !== request.editor ||
        editor()?.baseline?.target.revision !== target.revision
      )
        return;
      invalidateUsageLimits(host, { kind: 'connection', connectionId: target.connectionId });
      await adopt(
        { connectionId: target.connectionId, revision: target.revision },
        request.editor,
        'committed',
      );
    },
    async discover(request) {
      await discoverSavedConnection(request.editor);
    },
  });
  const loginAction = (method: string): LoginAction => ({
    editor: editor()!.instance,
    input: {
      expected: editor()!.baseline!.target,
      expectedCredential: credentialBasis(credential()),
      method,
    },
  });
  const signIn = async (request: ConnectionAction & { method: string }) => {
    if (!current(request) || busy()) return;
    if (!editor()?.baseline || dirty()) await saveConnection(request);
    if (!alive || editor()?.instance !== request.editor || !editor()?.baseline || dirty()) return;
    await login.start(loginAction(request.method));
  };
  const pendingSignIn = (r: ConnectionAction) => {
    const p = signInConfirmation();
    return current(r) && !busy() && p?.editor === r.editor ? p : null;
  };
  const requestSignIn = (r: ConnectionAction & { method: string }) => {
    const form = editor();
    if (!current(r) || !form || busy()) return;
    if (!requiresSubscriptionRiskAck(form.provider.identity)) return signIn(r);
    error.set('');
    notice.set('');
    signInConfirmation.set({ editor: r.editor, method: r.method });
  };
  const cancelSignIn = (r: ConnectionAction) => pendingSignIn(r) && signInConfirmation.set(null);
  const confirmSignIn = (r: ConnectionAction) => {
    const p = pendingSignIn(r);
    if (!p) return;
    signInConfirmation.set(null);
    return signIn({ ...r, method: p.method });
  };
  const reloadConnection = (request: ConnectionAction) => {
    if (!current(request) || !editor()?.baseline) return;
    return run(async () => {
      const form = editor()!;
      const detail = await adopt(basis(form.baseline!), form.instance, 'committed');
      if (!detail || !alive || editor()?.instance !== form.instance) return;
      editor.set({ ...editor()!, apiKey: '' });
      discovery.set('idle');
      await loadConnections();
    });
  };
  const refreshConnection = async () => {
    const form = editor();
    if (!form?.baseline || dirty()) return;
    const previousScope = connectionTestScope();
    const generation = ++read;
    try {
      const detail = await readDetail({ connectionId: form.baseline.target.connectionId });
      const status = await readCredential(detail);
      if (
        !alive ||
        generation !== read ||
        editor()?.instance !== form.instance ||
        dirty() ||
        confirmation() ||
        model()
      )
        return;
      editor.set({ ...editor()!, baseline: detail, ...fields(detail, editor()!.provider) });
      credential.set(status);
      clearModelTestsOnScopeChange(previousScope);
    } catch (reason) {
      if (generation === read) report(reason);
    }
  };
  const applySwitch = (request: ConnectionAction, local: Partial<ConnectionEditor>) => {
    const form = editor();
    if (!current(request) || !form || busy()) return;
    const clean = !!form.baseline && !dirty();
    editor.set({ ...form, ...local });
    if (clean) return saveConnection(request);
  };
  const toggleEnabled = (request: ConnectionAction & { enabled: boolean }) =>
    applySwitch(request, { enabled: request.enabled });
  const toggleServerSideCompaction = (request: ConnectionAction & { enabled: boolean }) =>
    applySwitch(request, { serverSideCompaction: request.enabled });
  const toggleRequestCompression = (request: ConnectionAction & { enabled: boolean }) =>
    applySwitch(request, { requestCompression: request.enabled });
  const fetchModels = async (form: ConnectionEditor & { baseline: Detail }) => {
    discovery.set('fetching');
    try {
      const result = await mutate('setup', 'discoverModels', form.baseline.target);
      if (result.kind === 'failed') {
        if (alive && editor()?.instance === form.instance) discovery.set('failed');
        return false;
      }
      if (result.kind !== 'ready') throw rejection(result);
      await adopt(result.connection, form.instance);
      if (!alive || editor()?.instance !== form.instance) return false;
      discovery.set('ready');
      await loadConnections();
      const current = editor();
      if (current?.baseline) {
        await testModelInline(current.baseline.target.connectionId, null, form.instance);
      }
      return true;
    } catch (reason) {
      if (alive && editor()?.instance === form.instance) discovery.set('idle');
      throw reason;
    }
  };
  const discoverSavedConnection = async (instance: number) => {
    const form = editor();
    if (
      !alive ||
      form?.instance !== instance ||
      !form.baseline ||
      !form.provider.descriptor.discovery ||
      (!form.provider.descriptor.anonymous && !credential()?.configured)
    )
      return;
    await fetchModels({ ...form, baseline: form.baseline });
  };
  const discover = (request: ConnectionAction) => {
    if (!current(request)) return;
    return run(async () => {
      const form = editor();
      if (!form?.baseline || dirty())
        throw new UiError('Save the connection changes before fetching models.');
      if (!form.provider.descriptor.anonymous && !credential()?.configured)
        throw new UiError('Add an API key or finish provider sign-in before fetching models.');
      if ((await fetchModels({ ...form, baseline: form.baseline })) && alive)
        notice.set(message('Model list refreshed.'));
    });
  };
  const setModelsEnabled = (request: ConnectionAction & { ids: string[]; enabled: boolean }) => {
    const form = editor();
    if (!current(request) || !form?.baseline?.editing || busy()) return;
    const currentIds = draftEnabledIds(form);
    const ids = new Set(currentIds);
    for (const id of request.ids) {
      if (request.enabled) ids.add(id);
      else ids.delete(id);
    }
    const nextIds = [...ids];
    if (sameModelSet(nextIds, currentIds)) return;
    editor.set({ ...form, enabledModelIds: nextIds });
  };
  const setModelEnabled = (request: ConnectionAction & { id: string; enabled: boolean }) =>
    setModelsEnabled({
      editor: request.editor,
      revision: request.revision,
      ids: [request.id],
      enabled: request.enabled,
    });
  const discardModelSelection = (request: ConnectionAction) => {
    const form = editor();
    if (!current(request) || !form?.baseline?.editing || busy()) return;
    if (error()) return reloadConnection(request);
    editor.set({
      ...form,
      enabledModelIds: [...form.baseline.editing.enabledModelIds],
    });
  };
  const editModel = (request: ConnectionAction & { id: string | null }) => {
    if (!current(request)) return;
    const id = request.id;
    const form = editor();
    if (busy() || !form?.baseline?.editing) return;
    if (dirty()) {
      error.set(message('Save or discard the connection changes before editing models.'));
      return;
    }
    const raw = id ? form.baseline.editing.modelOverrides?.[id] : undefined;
    model.set({
      catalogModel: raw?.catalogModel ?? null,
      originalId: id,
      id: id ?? '',
      label: raw?.displayName ?? '',
      limits: {
        contextWindow: raw?.contextWindow?.toString() ?? '',
        inputLimit: raw?.inputLimit?.toString() ?? '',
        maxOutputTokens: raw?.maxOutputTokens?.toString() ?? '',
        compactionThreshold: raw?.compactionThreshold?.toString() ?? '',
      },
      codeMode: raw?.codeMode ?? null,
      codeModeLanguage: raw?.codeModeLanguage ?? null,
      applyPatch: raw?.applyPatch ?? null,
      thinkingLevels: raw?.thinkingLevels ? [...raw.thinkingLevels] : null,
      defaultThinkingLevel: raw?.defaultThinkingLevel ?? null,
      defaults: null,
      effective: null,
    });
    confirmation.set(null);
    page.set('model');
    error.set('');
    notice.set('');
    void loadModelMetadata({ ...modelAction() });
  };
  const modelOverride = (
    current: ModelEditor,
    options?: { omitInvalidLimits?: boolean },
  ):
    | { kind: 'valid'; value: ModelOverride }
    | { kind: 'invalid'; field: (typeof modelLimitFields)[number]['label'] } => {
    const id = current.id.trim();
    const value: ModelOverride = {
      ...(editor()?.baseline?.editing?.modelOverrides?.[id] ?? {}),
    };
    if (current.catalogModel) value.catalogModel = current.catalogModel;
    else delete value.catalogModel;
    if (current.label) value.displayName = current.label;
    else delete value.displayName;
    if (current.thinkingLevels === null) delete value.thinkingLevels;
    else value.thinkingLevels = current.thinkingLevels;
    if (current.defaultThinkingLevel) value.defaultThinkingLevel = current.defaultThinkingLevel;
    else delete value.defaultThinkingLevel;
    if (current.codeMode === null) delete value.codeMode;
    else value.codeMode = current.codeMode;
    if (current.codeModeLanguage === null) delete value.codeModeLanguage;
    else value.codeModeLanguage = current.codeModeLanguage;
    if (current.applyPatch === null) delete value.applyPatch;
    else value.applyPatch = current.applyPatch;
    const states = parseModelLimitStates(current.limits);
    for (const { key, label } of modelLimitFields) {
      const state = states[key];
      if (state.kind === 'empty') delete value[key];
      else if (state.kind === 'invalid') {
        if (options?.omitInvalidLimits) delete value[key];
        else return { kind: 'invalid', field: label };
      } else value[key] = state.value;
    }
    return { kind: 'valid', value };
  };
  const modelProblems = (): Partial<Record<'id' | ModelLimitKey, ReturnType<typeof message>>> => {
    const value = model();
    if (!value) return {};
    const problems: Partial<Record<'id' | ModelLimitKey, ReturnType<typeof message>>> = {};
    const trimmedId = value.id.trim();
    if (value.originalId === null && trimmedId && knownModelIds().has(trimmedId)) {
      problems.id = message('This model already exists on this connection.');
    }
    const states = parseModelLimitStates(value.limits);
    for (const { key, label } of modelLimitFields) {
      if (states[key].kind === 'invalid') {
        problems[key] = message(
          '{field} must be a positive token count (for example, 128000, 128K, or 1.5M).',
          { field: message(label) },
        );
      }
    }
    const conflicts = findModelLimitConflicts(states, value.defaults);
    if (conflicts.inputLimit === 'exceeds_context_window' && !problems.inputLimit) {
      problems.inputLimit = message('Input limit cannot exceed context window.');
    }
    if (conflicts.compactionThreshold === 'exceeds_capacity' && !problems.compactionThreshold) {
      problems.compactionThreshold = message('Compaction threshold cannot exceed input capacity.');
    }
    return problems;
  };
  const modelProblem = () => {
    const problems = modelProblems();
    if (problems.id) return { field: 'Model ID' as const, text: problems.id };
    for (const { key, label } of modelLimitFields) {
      const text = problems[key];
      if (text) return { field: label, text };
    }
    return null;
  };
  const modelDirty = () => {
    const value = model();
    if (!value) return false;
    const parsed = modelOverride(value);
    if (parsed.kind === 'invalid') return true;
    if (value.originalId === null) return !!value.id.trim() || Object.keys(parsed.value).length > 0;
    return !sameValue(
      parsed.value,
      editor()?.baseline?.editing?.modelOverrides?.[value.originalId] ?? {},
    );
  };
  const loadModelMetadata = async (request: ModelAction) => {
    const connectionId = editor()!.baseline!.target.connectionId;
    const generation = ++modelRead;
    const current = model()!;
    const parsed = modelOverride(current, { omitInvalidLimits: true });
    modelLoading.set(false);
    const trimmedId = request.modelId.trim();
    if (
      !trimmedId ||
      parsed.kind === 'invalid' ||
      (current.originalId === null && knownModelIds().has(trimmedId))
    )
      return;
    modelLoading.set(true);
    try {
      const result = await host.query('settings', 'resolveModel', {
        connectionId,
        modelId: request.modelId.trim(),
        overrides: parsed.value,
      });
      if (generation !== modelRead || !currentModel(request)) return;
      if (
        result.kind !== 'ready' ||
        result.choice.selection.connectionId !== connectionId ||
        result.choice.selection.modelId !== request.modelId.trim()
      )
        return;
      model.set({
        ...model()!,
        defaults: result.defaults,
        effective: {
          thinkingLevels: [...result.choice.thinkingLevels],
          defaultThinkingLevel: result.choice.defaultThinkingLevel,
          limits: result.choice.limits ?? null,
        },
      });
    } catch (reason) {
      if (generation === modelRead && currentModel(request)) report(reason);
    } finally {
      if (alive && generation === modelRead) modelLoading.set(false);
    }
  };
  const changeModel = (change: Partial<ModelEditor>) => {
    const current = model();
    if (current && !busy()) {
      const identityChanged =
        (change.id !== undefined && change.id !== current.id) || change.catalogModel !== undefined;
      const capacityChanged =
        change.limits !== undefined &&
        (change.limits.contextWindow !== current.limits.contextWindow ||
          change.limits.inputLimit !== current.limits.inputLimit);
      const refresh =
        identityChanged ||
        change.thinkingLevels !== undefined ||
        change.defaultThinkingLevel !== undefined ||
        change.limits !== undefined;
      // Clear override-derived defaults (inputLimit, compactionThreshold) while keeping
      // catalog-inherited defaults (contextWindow, label, thinkingLevels) to avoid flicker
      // and prevent stale capacity clamping while resolveModel refreshes.
      const defaults = identityChanged
        ? null
        : capacityChanged && current.defaults
          ? { ...current.defaults, inputLimit: null, compactionThreshold: null }
          : current.defaults;
      model.set({
        ...current,
        ...change,
        defaults,
        effective: change.id !== undefined && change.id !== current.id ? null : current.effective,
      });
      if (refresh) void loadModelMetadata(modelAction());
    }
  };
  const toggleThinking = (request: ModelAction & { level: ThinkingLevel }) => {
    if (!currentModel(request)) return;
    const level = request.level;
    const current = model();
    if (!current || busy()) return;
    const effective = current.thinkingLevels ?? current.effective?.thinkingLevels ?? [];
    const levels = effective.includes(level)
      ? effective.filter((value) => value !== level)
      : [...effective, level];
    changeModel({
      thinkingLevels: levels,
      defaultThinkingLevel:
        current.defaultThinkingLevel && levels.includes(current.defaultThinkingLevel)
          ? current.defaultThinkingLevel
          : null,
    });
  };
  const useProviderThinking = (request: ModelAction) => {
    if (currentModel(request)) changeModel({ thinkingLevels: null, defaultThinkingLevel: null });
  };
  const defaultThinking = (request: ModelAction & { level: ThinkingLevel | null }) => {
    if (
      currentModel(request) &&
      (request.level === null ||
        (model()?.thinkingLevels ?? model()?.effective?.thinkingLevels)?.includes(request.level))
    )
      changeModel({ defaultThinkingLevel: request.level });
  };
  const changeTool = (
    request: ModelAction & {
      tool: 'codeMode' | 'applyPatch';
      enabled: boolean | null;
    },
  ) => {
    if (currentModel(request)) changeModel({ [request.tool]: request.enabled });
  };
  const changeCodeLanguage = (request: ModelAction & { language: CodeLanguage }) => {
    if (currentModel(request)) changeModel({ codeModeLanguage: request.language });
  };
  const showAdvanced = (request: ConnectionAction) => {
    if (current(request) && !busy() && page() === 'connection') page.set('advanced');
  };
  const saveModel = (request: ModelAction) => {
    if (!currentModel(request)) return;
    return run(async () => {
      const form = editor(),
        current = model();
      if (!form?.baseline?.editing || !current) return;
      if (dirty())
        throw new UiError('Save or discard the connection changes before editing models.');
      const id = current.id.trim();
      if (!id) throw new UiError('Enter the exact model ID accepted by the provider.');
      const facts = form.baseline.editing;
      if (current.originalId === null && knownModelIds().has(id))
        throw new UiError('This model already exists on this connection.');
      const problem = modelProblem();
      if (problem) throw new UiError(problem.text.key, problem.text.values);
      const overrides = { ...(facts.modelOverrides ?? {}) };
      const parsed = modelOverride(current);
      if (parsed.kind === 'invalid')
        throw new UiError(
          '{field} must be a positive token count (for example, 128000, 128K, or 1.5M).',
          {
            field: message(parsed.field),
          },
        );
      overrides[id] = parsed.value;
      const result = await mutate('settings', 'update', {
        expected: basis(form.baseline),
        changes: {
          ...(current.originalId === null
            ? { enabledModelIds: [...facts.enabledModelIds, id] }
            : {}),
          modelOverrides: overrides,
        },
      });
      if (result.kind !== 'committed' || !result.connection) throw rejection(result);
      await adopt(result.connection, form.instance);
      await loadConnections();
      if (alive) {
        model.set(null);
        page.set('connection');
        notice.set(message('Model saved.'));
        await testModelInline(result.connection.connectionId, id, form.instance);
      }
    });
  };
  const setDefault = (target: ModelSelection | null) => {
    if (!alive || !active() || busy() || revision() === null) return;
    return run(async () => {
      const result = await mutate('settings', 'setDefault', {
        expectedCatalogRevision: revision(),
        target,
      });
      if (result.kind !== 'committed') throw rejection(result);
      await loadConnections();
    });
  };
  const confirm = (request: RemovalAction) => {
    if (
      current(request) &&
      !busy() &&
      (request.kind !== 'model' || model()?.originalId === request.modelId) &&
      (request.kind !== 'key' || !dirty())
    ) {
      error.set('');
      confirmation.set(request.kind);
    }
  };
  const removalAction = (): RemovalAction => ({
    ...action(),
    kind: confirmation()!,
    modelId: model()?.originalId ?? null,
  });
  const remove = (request: RemovalAction) => {
    if (
      !current(request) ||
      confirmation() !== request.kind ||
      (request.kind === 'model' && model()?.originalId !== request.modelId) ||
      (request.kind === 'key' && dirty())
    )
      return;
    return run(async () => {
      const form = editor();
      if (!form?.baseline) return;
      const kind = confirmation();
      if (kind === 'connection') {
        const result = await mutate('settings', 'remove', {
          expected: basis(form.baseline),
        });
        if (result.kind !== 'committed') throw rejection(result);
        if (alive) {
          confirmation.set(null);
          editor.set(null);
          model.set(null);
          page.set('connections');
          notice.set(message('Connection removed.'));
        }
      } else if (kind === 'key') {
        const expected = credentialBasis(credential());
        if (!expected) return;
        const result = await mutate('settings', 'deleteCredential', {
          expected,
          expectedConnection: form.baseline.target,
        });
        if (result.kind !== 'committed') throw rejection(result);
        confirmation.set(null);
        invalidateUsageLimits(host, {
          kind: 'connection',
          connectionId: form.baseline.target.connectionId,
        });
        if (!(await adopt(basis(form.baseline), form.instance, 'committed'))) return;
        if (alive) notice.set(message('Stored provider credential removed.'));
      } else if (kind === 'model') {
        const current = model();
        if (!current?.originalId) return;
        const facts = form.baseline.editing!;
        const overrides = { ...(facts.modelOverrides ?? {}) };
        delete overrides[current.originalId];
        const result = await mutate('settings', 'update', {
          expected: basis(form.baseline),
          changes: {
            enabledModelIds: facts.enabledModelIds.filter(
              (id: string) => id !== current.originalId,
            ),
            modelOverrides: overrides,
          },
        });
        if (result.kind !== 'committed' || !result.connection) throw rejection(result);
        confirmation.set(null);
        await adopt(result.connection, form.instance);
        if (alive) {
          model.set(null);
          page.set('connection');
          notice.set(message('Model removed from this connection.'));
        }
      }
      await loadConnections();
    });
  };
  const leaveConnection = () => {
    cancelRead();
    editor.set(null);
    confirmation.set(null);
    signInConfirmation.set(null);
    selectedExternal.set(null);
    page.set('connections');
    void loadConnections();
  };
  const leaveEditor = () => {
    const current = editor();
    if (current?.baseline || current?.origin === 'connections') leaveConnection();
    else {
      cancelRead();
      editor.set(null);
      confirmation.set(null);
      signInConfirmation.set(null);
      selectedExternal.set(null);
      page.set('providers');
      error.set('');
      notice.set('');
      if (!providers().length) void loadProviders();
    }
  };
  const connectionEdited = () => {
    const form = editor();
    if (!form) return false;
    if (form.baseline) return dirty();
    const defaults = form.provider.descriptor.configurationDefaults as Record<
      string,
      unknown
    > | null;
    const slug = suggestedSlug(form.provider.identity);
    return (
      hasKey(form) ||
      (offersDictation() && !!form.useForDictation) ||
      form.name !== providerLabel(form.provider.descriptor.label) ||
      form.slug !== slug ||
      !form.enabled ||
      form.overlay.trim() !== 'null' ||
      form.baseUrl !== (defaults?.baseUrl ?? '')
    );
  };
  const clearDiscard = () => {
    leaving = null;
    discardTarget.set(null);
  };
  const back = () => {
    if (busy()) return false;
    if (discardTarget()) {
      clearDiscard();
      return false;
    }
    if (confirmation()) {
      confirmation.set(null);
      error.set('');
      return false;
    }
    if (signInConfirmation()) return (signInConfirmation.set(null), false);
    if (page() === 'model') {
      if (modelDirty()) {
        discardTarget.set('model');
        return false;
      }
      model.set(null);
      page.set('connection');
      return false;
    }
    if (page() === 'advanced') {
      page.set('connection');
      return false;
    }
    if (page() !== 'connections') {
      if (page() === 'connection' && connectionEdited()) {
        discardTarget.set('connection');
        return false;
      }
      if (page() === 'connection') leaveEditor();
      else leaveConnection();
      return false;
    }
    return true;
  };
  const deactivate = () => {
    cancelRead();
    clearDiscard();
    signInConfirmation.set(null);
    if (editor()) editor.set({ ...editor()!, instance: ++editorInstance });
  };
  const activate = () => {
    if (pendingInitialModel && page() === 'connections') void openInitialModel(pendingInitialModel);
    else if (page() === 'connections') void loadConnections();
    else if (page() === 'providers') void loadProviders();
    else if (page() === 'model') void loadModelMetadata(modelAction());
  };
  const refresh = () => {
    if (!alive || !active() || busy() || loading() || openingProvider()) return;
    if (confirmation() || signInConfirmation() || discardTarget()) return;
    if (page() === 'connections') void loadConnections();
    else if (page() === 'connection' || page() === 'advanced') void refreshConnection();
  };
  const reset = (target: ModelSelection | null = null) => {
    cancelRead();
    clearDiscard();
    connectionsFailed.set(false);
    editor.set(null);
    model.set(null);
    confirmation.set(null);
    signInConfirmation.set(null);
    selectedExternal.set(null);
    page.set('connections');
    pendingInitialModel = target;
    if (active()) activate();
  };
  const openInitialModel = async (target: ModelSelection) => {
    const catalogRead = read + 1;
    await loadConnections();
    if (!alive || !active() || catalogRead !== read || page() !== 'connections') return;
    const generation = read + 1;
    await openConnection({ connectionId: target.connectionId });
    if (
      !alive ||
      !active() ||
      generation !== read ||
      page() !== 'connection' ||
      editor()?.baseline?.target.connectionId !== target.connectionId
    )
      return;
    editModel({ ...action(), id: target.modelId });
    pendingInitialModel = null;
  };
  if (active()) activate();
  return {
    snapshot(): ModelSettingsSnapshot {
      // A request may have committed before its consumer retires the editable
      // credential basis. Keep this UI alive until that original is settled.
      if (busy()) throw new UiError('Wait for the current settings action to finish.');
      const currentDiscovery = discovery();
      return {
        page: page(),
        connections: connections(),
        providers: providers(),
        connectionQuery: connectionQuery(),
        providerQuery: providerQuery(),
        modelQuery: modelQuery(),
        revision: revision(),
        defaultTarget: defaultTarget(),
        next: next(),
        providerNext: providerNext(),
        editor: editor(),
        model: model(),
        credential: credential(),
        discovery: currentDiscovery === 'fetching' ? 'idle' : currentDiscovery,
        confirmation: confirmation(),
        selectedExternal: selectedExternal(),
        initialModel: pendingInitialModel,
      };
    },
    openModel(target: ModelSelection) {
      if (!alive || busy()) return;
      reset(target);
    },
    page,
    connections,
    providers,
    connectionQuery,
    providerQuery,
    openingProvider,
    selectedProvider,
    selectedExternal,
    selectExternal: (rt: string | null) => !busy() && selectedExternal.set(rt),
    failedProvider,
    modelQuery,
    filteredConnections,
    filteredProviders,
    filteredModels,
    modelCount: () => modelIndex().length,
    enabledModelCount,
    enabledModels,
    modelTest,
    representativeTest,
    setModelEnabled,
    setModelsEnabled,
    discardModelSelection,
    connectionFieldsDirty,
    modelsDirty,
    searchConnections,
    searchProviders,
    revision,
    defaultTarget,
    defaultModel,
    modelChoices,
    next,
    editor,
    model,
    modelLoading,
    credential,
    loading,
    connectionsFailed,
    discovery,
    busy,
    error,
    notice,
    pending,
    pendingKnown,
    confirmation,
    signInConfirmation,
    discardTarget,
    discardEdits(request: ConnectionAction) {
      if (!current(request) || busy()) return;
      const target = discardTarget();
      const next = leaving;
      clearDiscard();
      if (target === 'model') {
        confirmation.set(null);
        model.set(null);
        page.set('connection');
      } else if (target === 'connection') leaveEditor();
      next?.();
    },
    keepEditing: clearDiscard,
    leave(next: () => void) {
      if (discardTarget() || confirmation()) return;
      signInConfirmation.set(null);
      const target =
        page() === 'model' && modelDirty()
          ? 'model'
          : editor() && connectionEdited()
            ? 'connection'
            : null;
      if (!target) next();
      else {
        leaving = next;
        discardTarget.set(target);
      }
    },
    dirty,
    action,
    login,
    loginAction,
    signIn,
    requestSignIn,
    cancelSignIn,
    confirmSignIn,
    reloadConnection,
    editableBaseUrl: () =>
      !requiresSubscriptionRiskAck(editor()!.provider.identity) &&
      (!!editor()?.provider.descriptor.customEndpoint || 'baseUrl' in configuration(editor()!)),
    modelAction,
    modelDirty,
    modelProblem,
    modelProblems,
    removalAction,
    loadConnections,
    loadProviders,
    newConnection,
    chooseProvider,
    chooseProviderVariant,
    openConnection,
    providerNext,
    edit,
    saveConnection,
    setUsageAccessKey,
    offersDictation,
    toggleDictation(request: ConnectionAction) {
      const form = editor();
      if (form && current(request) && !busy() && offersDictation())
        editor.set({ ...form, useForDictation: !form.useForDictation });
    },
    toggleEnabled,
    supportsServerSideCompaction: () => supportsServerSideCompaction(editor()!.provider),
    toggleServerSideCompaction,
    supportsRequestCompression: () => supportsRequestCompression(editor()!.provider),
    toggleRequestCompression,
    discover,
    testModel,
    editModel,
    changeModel,
    chooseCatalogModel(request: ModelAction & { reference: CatalogModelReference | null }) {
      if (currentModel(request)) changeModel({ catalogModel: request.reference });
    },
    readCatalogModels(query: string, after: CatalogModelReference | null) {
      return host.query('settings', 'catalogModels', { query, ...(after ? { after } : {}) });
    },
    toggleThinking,
    useProviderThinking,
    defaultThinking,
    changeTool,
    changeCodeLanguage,
    showAdvanced,
    saveModel,
    setDefault,
    confirm,
    remove,
    cancelRemoval(request: RemovalAction) {
      if (
        current(request) &&
        !busy() &&
        confirmation() === request.kind &&
        (request.kind !== 'model' || model()?.originalId === request.modelId)
      ) {
        confirmation.set(null);
        error.set('');
      }
    },
    navigation: () =>
      JSON.stringify([
        page(),
        editor()?.instance,
        editor()?.baseline?.target.revision,
        model()?.originalId,
        model()?.id,
        confirmation(),
        signInConfirmation() !== null,
      ]),
    activate,
    deactivate,
    refresh,
    reset,
    cancel() {
      if (page() === 'providers' && providerQuery() && !openingProvider()) {
        searchProviders('');
        selectedProvider.set(null);
        return false;
      }
      return back();
    },
    back,
  };
}
export type ModelSettingsOwner = ReturnType<typeof createModelSettings>;
