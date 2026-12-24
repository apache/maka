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

import { randomUUID } from 'crypto';
import { host as nativeHost } from 'maka/host';
import {
  batch,
  cleanup,
  computed,
  effect,
  platform,
  signal,
  Storage,
  untracked,
  windowSize,
} from 'nsh';
import type {
  AgentDirectories,
  AgentImportChange,
  AgentImportPreview,
  AgentImportPreviewItem,
  AgentImportResult,
  AgentImportSource,
  AgentImportsPage,
  AgentImportsRead,
  AgentProjectCursor,
  AgentProjectsRead,
  ServiceMethods,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Host } from './host';
import { canUseNativeFolderPicker, chooseNativeFolder } from './nativeFolderPicker';
import {
  buildImportLocation,
  groupImportEntries,
  IMPORT_DEFAULT_PROBES,
  IMPORT_TOOLS,
  importEntryKey,
  importToolSpec,
  inferImportProbeId,
  mergeCatalogItems,
  parseProbedImportTools,
  probeDefaultImportSources,
  serializeProbedImportTools,
  type ImportBackendClient,
  type ImportCatalogItem,
  type ImportProbeId,
  type ImportSettingsPageTarget,
  type ImportToolFilter,
  type ImportToolKind,
} from './importConversationCore';
import { tr } from './locale';
import { mutateRoot, type RootClient } from './rootClient';
import { rootWrite } from './rootWrites';
import { unwrapControlReceipt } from './sessionLifecycle';
import { errorText, renderText } from './text';

export interface ImportProjectOption {
  readonly id: string;
  readonly name: string;
  readonly path: string;
}

export type ImportPickerOverlay =
  | { kind: 'workspace'; instance: number }
  | { kind: 'source'; tool: ImportToolKind; instance: number };

const SEARCH_DEBOUNCE_MS = 200;

class SettledImportRejectionError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'SettledImportRejectionError';
  }
}

function sourcePathsSignature(list: readonly AgentImportSource[]): string {
  return JSON.stringify(list.map((s) => [s.id, s.path, s.location]));
}

export function createImportSettings(
  host: Host,
  active: () => boolean,
  callbacks?: {
    openSession?: () => ((sessionId: string) => Promise<boolean>) | null;
    mutateImport?: (
      input: AgentImportChange,
      options?: { readonly operationId?: string },
    ) => Promise<AgentImportResult>;
  },
) {
  const narrowLayout = () => platform.idiom === 'terminal' || windowSize().width < 760;
  const narrowStep = signal<'list' | 'preview'>('list');

  const revision = signal(0);
  const sources = signal<readonly AgentImportSource[]>([]);
  const loadingSources = signal(true);
  const sourcesError = signal('');
  const managingSources = signal(false);
  const openCodeDbName = signal('opencode.db');
  const sourceMutationBusy = signal(false);
  const sourceMutationError = signal('');
  const projects = signal<readonly ImportProjectOption[]>([]);

  const toolFilter = signal<ImportToolFilter>('all');
  const searchDraft = signal('');
  const searchText = signal('');
  const cwdFilter = signal<string | null>(null);
  const cwdDraft = signal('');
  const includeArchived = signal(false);
  const filterPopoverOpen = signal(false);

  const items = signal<readonly ImportCatalogItem[]>([]);
  const cursors = signal<ReadonlyMap<string, string | null>>(new Map());
  const loadingCatalog = signal(false);
  const loadingMore = signal(false);
  const catalogError = signal('');
  const loadMoreError = signal('');

  const selectedKey = signal<string | null>(null);
  const selectedItem = computed<ImportCatalogItem | null>(() => {
    const key = selectedKey();
    if (!key) return null;
    return items().find((item) => item.key === key) ?? null;
  });

  const preview = signal<AgentImportPreview | null>(null);
  const previewItems = signal<readonly AgentImportPreviewItem[]>([]);
  const loadingPreview = signal(false);
  const loadingMorePreview = signal(false);
  const previewError = signal('');
  const previewMoreError = signal('');
  const expandedPreviewIndices = signal<ReadonlySet<number>>(new Set());

  const titleDraft = signal('');
  const titleEditedByUser = signal(false);
  const manualWorkspacePath = signal<string | null>(null);
  const targetWorkspacePath = computed<string | null>(() => {
    const manual = manualWorkspacePath();
    if (manual) return manual;
    const fromPreview = preview()?.cwd?.trim();
    if (fromPreview) return fromPreview;
    const fromEntry = selectedItem()?.entry.cwd?.trim();
    if (fromEntry) return fromEntry;
    const fromCwd = cwdFilter()?.trim();
    if (fromCwd) return fromCwd;
    return projects()[0]?.path ?? null;
  });

  const importing = signal(false);
  const openingSession = signal(false);
  const pickingFolder = signal(false);
  const actionBusy = () => importing() || openingSession() || pickingFolder();
  const changedNotice = signal(false);
  const actionError = signal('');

  let pickerCounter = 0;
  const pickerOverlay = signal<ImportPickerOverlay | null>(null);

  const now = signal(Date.now());
  const configuredTools = computed<readonly ImportToolKind[]>(() => {
    const seen = new Set<ImportToolKind>();
    for (const source of sources()) {
      seen.add(source.location.kind);
    }
    return IMPORT_TOOLS.map((tool) => tool.kind).filter((kind) => seen.has(kind));
  });
  const activeSources = computed<readonly AgentImportSource[]>(() => {
    const filter = toolFilter();
    const list = sources();
    if (filter === 'all') return list;
    return list.filter((source) => source.location.kind === filter);
  });
  const groupedItems = computed(() => groupImportEntries(items(), now()));
  const hasMoreCatalog = computed(() => {
    for (const cursor of cursors().values()) {
      if (cursor !== null) return true;
    }
    return false;
  });
  const hasActiveFilters = () => Boolean(cwdFilter()) || includeArchived();

  let alive = true;
  let loadGeneration = 0;
  let catalogGeneration = 0;
  let previewGeneration = 0;
  let projectsGeneration = 0;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  let probedOnce = false;
  let sourcesDirty = false;
  let workspaceFromTarget = false;
  let pendingCopyOp: { intentKey: string; operationId: string } | null = null;

  const clearPreviewSelection = () => {
    previewGeneration += 1;
    selectedKey.set(null);
    narrowStep.set('list');
    preview.set(null);
    previewItems.set([]);
    loadingPreview.set(false);
    loadingMorePreview.set(false);
    previewError.set('');
    previewMoreError.set('');
    changedNotice.set(false);
  };

  cleanup(() => {
    alive = false;
    pendingCopyOp = null;
    if (searchTimer !== null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
  });

  const client: ImportBackendClient = {
    importDirectories: (input: AgentDirectories) => host.query('agent', 'importDirectories', input),
    imports: (input: AgentImportsRead) => host.query('agent', 'imports', input),
    mutate: async (input: AgentImportChange, options?: { readonly operationId?: string }) => {
      if (callbacks?.mutateImport) {
        return callbacks.mutateImport(input, options);
      }
      if (
        options?.operationId &&
        host.localFolderPicker === false &&
        host.rootId &&
        host.rootId !== '__web__' &&
        typeof (nativeHost as { rootMutate?: unknown }).rootMutate === 'function'
      ) {
        const reply = await mutateRoot(
          rootWrite(host.rootId, 'import', input, options.operationId),
        );
        if (reply.kind === 'rejected') throw new SettledImportRejectionError(reply.error);
        return reply.value;
      }
      return unwrapControlReceipt(
        'import',
        (await host.mutation('agent', 'import', input)).reply,
      ) as AgentImportResult;
    },
  };

  const queryDirectories: RootClient['query'] = ((
    endpoint: 'agent' | 'settings',
    method: string,
    input: unknown,
  ) => {
    if (endpoint === 'agent' && method === 'directories') {
      return host.query('agent', 'importDirectories', input as AgentDirectories);
    }
    return (host.query as (e: string, m: string, i: unknown) => Promise<unknown>)(
      endpoint,
      method,
      input,
    );
  }) as RootClient['query'];

  const loadProjects = async () => {
    const gen = ++projectsGeneration;
    try {
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const collected: ImportProjectOption[] = [];
        let cursor: AgentProjectCursor | null = null;
        for (;;) {
          const page: ServiceMethods['agent']['projects']['output'] = await host.query(
            'agent',
            'projects',
            {
              kind: 'list',
              cursor,
            } satisfies AgentProjectsRead,
          );
          if (!alive || gen !== projectsGeneration) return;
          if (page.kind === 'changed') break;
          if (page.kind !== 'projects') return;
          for (const project of page.projects) {
            if (!project.archived && project.path) {
              collected.push({
                id: project.reference.id,
                name: project.name,
                path: project.path,
              });
            }
          }
          if (page.next === null || (cursor && page.next.after === cursor.after)) {
            projects.set(collected);
            return;
          }
          cursor = page.next;
        }
      }
    } catch {
      // Project shortcuts in the filter popover are optional; keep existing list on read error.
    }
  };

  const setManualWorkspacePath = (path: string | null) => {
    workspaceFromTarget = false;
    manualWorkspacePath.set(path);
  };

  const commitCwdDraft = () => {
    const next = cwdDraft().trim() || null;
    if (cwdFilter() !== next) {
      batch(() => {
        cwdFilter.set(next);
        if (workspaceFromTarget) {
          workspaceFromTarget = false;
          manualWorkspacePath.set(null);
        }
      });
    }
  };

  const selectProjectCwd = (path: string) => {
    batch(() => {
      cwdFilter.set(path);
      cwdDraft.set(path);
      if (workspaceFromTarget) {
        workspaceFromTarget = false;
        manualWorkspacePath.set(null);
      }
    });
  };

  const clearCwdFilter = () => {
    workspaceFromTarget = false;
    batch(() => {
      cwdFilter.set(null);
      cwdDraft.set('');
      manualWorkspacePath.set(null);
    });
  };

  const onSearchDraftChange = (value: string) => {
    searchDraft.set(value);
    if (searchTimer !== null) clearTimeout(searchTimer);
    searchTimer = setTimeout(() => {
      searchTimer = null;
      if (alive) searchText.set(value.trim());
    }, SEARCH_DEBOUNCE_MS);
  };

  const clearSearch = () => {
    if (searchTimer !== null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    batch(() => {
      searchDraft.set('');
      searchText.set('');
    });
  };

  const clearAllFilters = () => {
    clearSearch();
    workspaceFromTarget = false;
    batch(() => {
      cwdFilter.set(null);
      cwdDraft.set('');
      includeArchived.set(false);
      manualWorkspacePath.set(null);
    });
  };

  const loadPreviewForItem = async (
    item: ImportCatalogItem,
    options?: {
      keepTitle?: boolean;
      clearOnError?: boolean;
      loadGen?: number;
      changedRetryDepth?: number;
    },
  ) => {
    const myLoadGen = options?.loadGen ?? loadGeneration;
    const myPreviewGen = ++previewGeneration;
    const currentRev = untracked(revision);

    batch(() => {
      loadingPreview.set(true);
      loadingMorePreview.set(false);
      previewError.set('');
      previewMoreError.set('');
      actionError.set('');
      if (!options?.keepTitle) {
        changedNotice.set(false);
        preview.set(null);
        previewItems.set([]);
        expandedPreviewIndices.set(new Set());
        titleDraft.set(item.entry.title || '');
        titleEditedByUser.set(false);
      }
    });

    const failPreview = (message: string) => {
      batch(() => {
        changedNotice.set(false);
        if (options?.clearOnError) {
          preview.set(null);
          previewItems.set([]);
        }
        previewError.set(message);
        loadingPreview.set(false);
      });
    };

    try {
      const page = await client.imports({
        kind: 'preview',
        source: { id: item.source.id, revision: currentRev },
        entry: { sessionId: item.entry.id, path: item.entry.path },
        digest: null,
        after: 0,
      });
      if (!alive || myLoadGen !== loadGeneration || myPreviewGen !== previewGeneration) return;
      if (page.kind === 'preview') {
        batch(() => {
          preview.set(page.preview);
          previewItems.set(page.preview.items);
          if (!options?.keepTitle || !untracked(titleEditedByUser)) {
            titleDraft.set(page.preview.title || item.entry.title || '');
          }
          loadingPreview.set(false);
        });
        return;
      }
      if (page.kind === 'changed') {
        if ((options?.changedRetryDepth ?? 0) < 1) {
          try {
            const latest = await client.imports({ kind: 'sources' });
            if (!alive || myLoadGen !== loadGeneration || myPreviewGen !== previewGeneration)
              return;
            if (
              latest.kind === 'sources' &&
              (latest.revision !== currentRev ||
                sourcePathsSignature(latest.sources) !== sourcePathsSignature(untracked(sources)))
            ) {
              batch(() => {
                revision.set(latest.revision);
                sources.set(latest.sources);
              });
              void loadPreviewForItem(item, {
                ...options,
                loadGen: myLoadGen,
                changedRetryDepth: 1,
              });
              return;
            }
          } catch {
            // Fall through to surface the source change error.
          }
        }
        failPreview(tr('A source folder changed on disk. Re-select it in Sources…'));
        return;
      }
      failPreview(tr('Could not load conversation preview.'));
    } catch (reason) {
      if (!alive || myLoadGen !== loadGeneration || myPreviewGen !== previewGeneration) return;
      failPreview(renderText(errorText(reason, 'Could not load conversation preview.')));
    }
  };

  const loadMorePreview = async () => {
    const currentPreview = preview();
    const item = selectedItem();
    if (!currentPreview || !item || currentPreview.next === null || loadingMorePreview()) return;
    const myLoadGen = loadGeneration;
    const myPreviewGen = previewGeneration;
    batch(() => {
      loadingMorePreview.set(true);
      previewMoreError.set('');
    });
    try {
      const page = await client.imports({
        kind: 'preview',
        source: currentPreview.selection.source,
        entry: currentPreview.selection.entry,
        digest: currentPreview.selection.digest,
        after: currentPreview.next,
      });
      if (!alive || myLoadGen !== loadGeneration || myPreviewGen !== previewGeneration) return;
      if (page.kind === 'preview') {
        batch(() => {
          preview.set(page.preview);
          previewItems.set([...previewItems(), ...page.preview.items]);
          loadingMorePreview.set(false);
        });
        return;
      }
      if (page.kind === 'changed') {
        loadingMorePreview.set(false);
        if (untracked(selectedKey) === item.key) {
          changedNotice.set(true);
          void loadPreviewForItem(item, {
            keepTitle: true,
            clearOnError: true,
            loadGen: myLoadGen,
          });
        }
        return;
      }
      batch(() => {
        loadingMorePreview.set(false);
        previewMoreError.set(tr('Could not load more messages.'));
      });
    } catch (reason) {
      if (!alive || myLoadGen !== loadGeneration || myPreviewGen !== previewGeneration) return;
      batch(() => {
        loadingMorePreview.set(false);
        previewMoreError.set(renderText(errorText(reason, 'Could not load more messages.')));
      });
    }
  };

  const selectEntry = (item: ImportCatalogItem, openPreviewOnNarrow = true) => {
    if (actionBusy()) return;
    selectedKey.set(item.key);
    if (openPreviewOnNarrow && narrowLayout()) {
      narrowStep.set('preview');
    }
    void loadPreviewForItem(item);
  };

  const fetchCatalogPage = async (reset: boolean, options?: { changedRetryDepth?: number }) => {
    const myLoadGen = loadGeneration;
    const myCatalogGen = reset ? ++catalogGeneration : catalogGeneration;
    const currentSources = untracked(activeSources);
    const currentRev = untracked(revision);
    const queryText = untracked(searchText);
    const queryCwd = untracked(cwdFilter);
    const archived = untracked(includeArchived);
    const prevCursors = reset ? new Map<string, string | null>() : new Map(untracked(cursors));

    if (currentSources.length === 0) {
      if (reset) sourcesDirty = false;
      batch(() => {
        items.set([]);
        cursors.set(new Map());
        loadingCatalog.set(false);
        loadingMore.set(false);
        catalogError.set('');
        loadMoreError.set('');
        clearPreviewSelection();
      });
      return;
    }

    const sourcesToFetch = reset
      ? currentSources
      : currentSources.filter((source) => prevCursors.get(source.id) != null);

    if (sourcesToFetch.length === 0) {
      loadingMore.set(false);
      return;
    }

    batch(() => {
      if (reset) {
        loadingCatalog.set(true);
        catalogError.set('');
        loadMoreError.set('');
      } else {
        loadingMore.set(true);
        loadMoreError.set('');
      }
    });

    const nextCursors = new Map<string, string | null>(prevCursors);
    const fetched: ImportCatalogItem[] = [];
    const changedSourceIds: string[] = [];
    let firstError = '';

    await Promise.all(
      sourcesToFetch.map(async (source) => {
        const cursor = reset ? null : (prevCursors.get(source.id) ?? null);
        try {
          const page = await client.imports({
            kind: 'catalog',
            source: { id: source.id, revision: currentRev },
            query: {
              text: queryText,
              cwd: queryCwd,
              includeArchived: archived,
              cursor,
            },
          });
          if (page.kind === 'catalog') {
            nextCursors.set(source.id, page.next);
            for (const entry of page.entries) {
              fetched.push({
                key: importEntryKey(source.id, entry),
                source,
                tool: source.location.kind,
                entry,
              });
            }
          } else if (page.kind === 'changed') {
            changedSourceIds.push(source.id);
            nextCursors.set(source.id, null);
          } else {
            if (reset) {
              nextCursors.set(source.id, null);
            }
            if (!firstError) {
              firstError = reset
                ? tr('Could not load conversations.')
                : tr('Could not load more conversations.');
            }
          }
        } catch (reason) {
          if (reset) {
            nextCursors.set(source.id, null);
          }
          if (!firstError) {
            firstError = renderText(
              errorText(
                reason,
                reset ? 'Could not load conversations.' : 'Could not load more conversations.',
              ),
            );
          }
        }
      }),
    );

    if (!alive || myLoadGen !== loadGeneration || myCatalogGen !== catalogGeneration) return;

    if (changedSourceIds.length > 0) {
      if ((options?.changedRetryDepth ?? 0) < 1) {
        try {
          const latest = await client.imports({ kind: 'sources' });
          if (!alive || myLoadGen !== loadGeneration || myCatalogGen !== catalogGeneration) return;
          if (
            latest.kind === 'sources' &&
            (latest.revision !== currentRev ||
              sourcePathsSignature(latest.sources) !== sourcePathsSignature(untracked(sources)))
          ) {
            batch(() => {
              revision.set(latest.revision);
              sources.set(latest.sources);
              changedNotice.set(false);
              catalogError.set('');
              loadMoreError.set('');
              const currentFilter = untracked(toolFilter);
              if (
                currentFilter !== 'all' &&
                !latest.sources.some((source) => source.location.kind === currentFilter)
              ) {
                toolFilter.set('all');
              }
            });
            void fetchCatalogPage(true, { changedRetryDepth: 1 });
            return;
          }
        } catch {
          // Fall through and surface the source change notice without looping.
        }
      }
      if (!firstError) {
        firstError = tr('A source folder changed on disk. Re-select it in Sources…');
      }
    }

    const merged = mergeCatalogItems(reset ? fetched : [...untracked(items), ...fetched]);
    const previousKey = untracked(selectedKey);
    const stillSelected = previousKey ? merged.find((item) => item.key === previousKey) : undefined;
    const nextSelected = stillSelected ?? (!narrowLayout() ? (merged[0] ?? null) : null);
    const previewRevisionStale =
      Boolean(nextSelected) &&
      nextSelected!.key === previousKey &&
      untracked(preview)?.selection.source.revision !== untracked(revision);

    if (reset && changedSourceIds.length === 0) {
      sourcesDirty = false;
    }

    batch(() => {
      now.set(Date.now());
      items.set(merged);
      cursors.set(nextCursors);
      loadingCatalog.set(false);
      loadingMore.set(false);
      if (reset) {
        catalogError.set(firstError);
      } else {
        loadMoreError.set(firstError);
      }
      if (!nextSelected) {
        clearPreviewSelection();
      } else {
        selectedKey.set(nextSelected.key);
      }
    });

    if (nextSelected && (nextSelected.key !== previousKey || previewRevisionStale)) {
      void loadPreviewForItem(nextSelected, {
        keepTitle: previewRevisionStale,
        loadGen: myLoadGen,
      });
    }
  };

  const probedToolsKey = `maka.import.probedTools.v1.${host.rootId}`;
  const markToolsProbed = async (tools: Iterable<ImportProbeId>) => {
    try {
      const existing = parseProbedImportTools(await Storage.getItem(probedToolsKey));
      for (const tool of tools) existing.add(tool);
      await Storage.setItem(probedToolsKey, serializeProbedImportTools(existing));
    } catch {
      // Storage persistence is optional; ignore write errors.
    }
  };

  const loadSourcesAndCatalog = async (allowProbe: boolean) => {
    const myLoadGen = ++loadGeneration;
    batch(() => {
      importing.set(false);
      openingSession.set(false);
      pickingFolder.set(false);
      sourceMutationBusy.set(false);
      loadingSources.set(true);
      loadingCatalog.set(false);
      loadingMore.set(false);
      sourcesError.set('');
      catalogError.set('');
      loadMoreError.set('');
      sourceMutationError.set('');
      actionError.set('');
      items.set([]);
      cursors.set(new Map());
      clearPreviewSelection();
    });

    try {
      const page: AgentImportsPage = await client.imports({ kind: 'sources' });
      if (!alive || myLoadGen !== loadGeneration) return;
      if (page.kind !== 'sources') {
        batch(() => {
          loadingSources.set(false);
          sourcesError.set(tr('Conversation sources are unavailable on this computer.'));
        });
        return;
      }

      let currentRev = page.revision;
      let currentSources: readonly AgentImportSource[] = page.sources;

      if (allowProbe) {
        let storageReadable = true;
        let skipTools = new Set<ImportProbeId>();
        try {
          skipTools = parseProbedImportTools(await Storage.getItem(probedToolsKey));
        } catch {
          storageReadable = false;
        }
        if (!alive || myLoadGen !== loadGeneration) return;
        for (const source of currentSources) {
          skipTools.add(inferImportProbeId(source));
        }
        const shouldProbe = storageReadable
          ? IMPORT_DEFAULT_PROBES.some((probe) => !skipTools.has(probe.id))
          : currentSources.length === 0;
        if (shouldProbe) {
          const probed = await probeDefaultImportSources(
            client,
            currentRev,
            () => alive && myLoadGen === loadGeneration,
            { existingSources: currentSources, skipTools },
          );
          if (!alive || myLoadGen !== loadGeneration) return;
          currentRev = probed.revision;
          currentSources = probed.sources;
          if (storageReadable && probed.probed) {
            void markToolsProbed(IMPORT_DEFAULT_PROBES.map((probe) => probe.id));
          }
        }
      }
      probedOnce = true;

      batch(() => {
        revision.set(currentRev);
        sources.set(currentSources);
        loadingSources.set(false);
        const currentFilter = untracked(toolFilter);
        if (
          currentFilter !== 'all' &&
          !currentSources.some((source) => source.location.kind === currentFilter)
        ) {
          toolFilter.set('all');
        }
      });

      if (currentSources.length > 0 && !untracked(managingSources)) {
        void fetchCatalogPage(true);
      }
    } catch (reason) {
      if (!alive || myLoadGen !== loadGeneration) return;
      batch(() => {
        loadingSources.set(false);
        sourcesError.set(renderText(errorText(reason, 'Could not load conversation sources.')));
      });
    }
  };

  let filtersInitialized = false;
  effect(() => {
    toolFilter();
    searchText();
    cwdFilter();
    includeArchived();
    if (!filtersInitialized) {
      filtersInitialized = true;
      return;
    }
    if (
      active() &&
      !untracked(managingSources) &&
      !untracked(loadingSources) &&
      untracked(sources).length > 0
    ) {
      void fetchCatalogPage(true);
    }
  });

  const addSourceFolder = async (tool: ImportToolKind, folderPath: string) => {
    if (busy() || loadingSources()) return;
    const myLoadGen = loadGeneration;
    const spec = importToolSpec(tool);
    const db = openCodeDbName().trim() || spec.defaultDatabase || 'opencode.db';
    batch(() => {
      sourceMutationBusy.set(true);
      sourceMutationError.set('');
    });
    try {
      const result = await client.mutate({
        kind: 'save_source',
        revision: untracked(revision),
        id: null,
        name: spec.label,
        location: buildImportLocation(tool, folderPath, db),
      });
      if (!alive || myLoadGen !== loadGeneration) return;
      if (result.kind === 'sources') {
        sourcesDirty = true;
        const reloadNow = !untracked(managingSources);
        batch(() => {
          revision.set(result.revision);
          sources.set(result.sources);
          sourceMutationBusy.set(false);
          changedNotice.set(false);
          catalogError.set('');
          loadMoreError.set('');
          loadingCatalog.set(false);
          loadingMore.set(false);
        });
        if (reloadNow) {
          void fetchCatalogPage(true);
        }
        return;
      }
      sourceMutationBusy.set(false);
      if (result.kind === 'changed') {
        void loadSourcesAndCatalog(false);
        return;
      }
      sourceMutationError.set(tr('Could not add this folder. Check that the path is accessible.'));
    } catch (reason) {
      if (!alive || myLoadGen !== loadGeneration) return;
      batch(() => {
        sourceMutationBusy.set(false);
        sourceMutationError.set(renderText(errorText(reason, 'Could not add this folder.')));
      });
    }
  };

  const removeSource = async (id: string) => {
    if (busy() || loadingSources()) return;
    const removedSource = untracked(sources).find((source) => source.id === id);
    const removedProbe = removedSource ? inferImportProbeId(removedSource) : null;
    const myLoadGen = loadGeneration;
    batch(() => {
      sourceMutationBusy.set(true);
      sourceMutationError.set('');
    });
    try {
      const result = await client.mutate({
        kind: 'remove_source',
        revision: untracked(revision),
        id,
      });
      if (!alive || myLoadGen !== loadGeneration) return;
      if (result.kind === 'sources') {
        sourcesDirty = true;
        if (removedProbe) {
          void markToolsProbed([removedProbe]);
        }
        batch(() => {
          revision.set(result.revision);
          sources.set(result.sources);
          sourceMutationBusy.set(false);
          changedNotice.set(false);
          catalogError.set('');
          loadMoreError.set('');
          loadingCatalog.set(false);
          loadingMore.set(false);
          const currentFilter = untracked(toolFilter);
          if (
            currentFilter !== 'all' &&
            !result.sources.some((source) => source.location.kind === currentFilter)
          ) {
            toolFilter.set('all');
          }
        });
        return;
      }
      sourceMutationBusy.set(false);
      if (result.kind === 'changed') {
        void loadSourcesAndCatalog(false);
        return;
      }
      sourceMutationError.set(tr('Could not remove this source.'));
    } catch (reason) {
      if (!alive || myLoadGen !== loadGeneration) return;
      batch(() => {
        sourceMutationBusy.set(false);
        sourceMutationError.set(renderText(errorText(reason, 'Could not remove this source.')));
      });
    }
  };

  const openSources = () => {
    if (busy()) return;
    catalogGeneration += 1;
    batch(() => {
      filterPopoverOpen.set(false);
      managingSources.set(true);
      loadingCatalog.set(false);
      loadingMore.set(false);
      sourceMutationError.set('');
    });
  };

  const finishSourcesManagement = () => {
    const needsReload = sourcesDirty || untracked(items).length === 0;
    batch(() => {
      managingSources.set(false);
      sourceMutationError.set('');
      changedNotice.set(false);
      catalogError.set('');
      loadMoreError.set('');
    });
    if (untracked(sources).length > 0) {
      if (needsReload && !untracked(loadingSources)) void fetchCatalogPage(true);
    } else {
      sourcesDirty = false;
      batch(() => {
        items.set([]);
        cursors.set(new Map());
        clearPreviewSelection();
      });
    }
  };

  const runImportCopy = async () => {
    const currentPreview = preview();
    const item = selectedItem();
    const workspacePath = targetWorkspacePath();
    if (!currentPreview || !item || !workspacePath || actionBusy()) return;

    const myLoadGen = loadGeneration;
    const title =
      titleDraft().trim() ||
      currentPreview.title ||
      item.entry.title ||
      tr('Imported conversation');

    // Reuse the pending operationId across retries for the exact same copy intent
    // so an interrupted remote RPC reconciles idempotently without duplicate sessions.
    const intentKey = JSON.stringify([
      host.rootId ?? '',
      item.key,
      currentPreview.selection.digest,
      workspacePath,
      title,
    ]);
    const operationId =
      pendingCopyOp && pendingCopyOp.intentKey === intentKey
        ? pendingCopyOp.operationId
        : randomUUID();
    pendingCopyOp = { intentKey, operationId };

    batch(() => {
      importing.set(true);
      actionError.set('');
      changedNotice.set(false);
    });

    try {
      const result = await client.mutate(
        {
          kind: 'copy',
          selection: currentPreview.selection,
          path: workspacePath,
          title,
        },
        { operationId },
      );
      if (pendingCopyOp?.operationId === operationId) {
        pendingCopyOp = null;
      }
      if (!alive || myLoadGen !== loadGeneration) return;
      if (result.kind === 'imported') {
        const opener = callbacks?.openSession?.();
        let opened = false;
        let openFailure = '';
        if (opener) {
          try {
            opened = await opener(result.session.id);
          } catch (reason) {
            openFailure = renderText(errorText(reason, 'Could not open the conversation.'));
          }
        }
        if (!alive || myLoadGen !== loadGeneration) return;
        batch(() => {
          importing.set(false);
          if (!opened) {
            actionError.set(openFailure || tr('Could not open the conversation.'));
          }
        });
        if (!opened && active() && !untracked(managingSources)) {
          void fetchCatalogPage(true);
        }
        return;
      }
      importing.set(false);
      if (result.kind === 'changed') {
        if (untracked(selectedKey) === item.key) {
          changedNotice.set(true);
          void loadPreviewForItem(item, {
            keepTitle: true,
            clearOnError: true,
            loadGen: myLoadGen,
          });
        }
        return;
      }
      actionError.set(
        result.kind === 'invalid'
          ? tr('This conversation could not be imported.')
          : tr('Import is temporarily unavailable. Check the target workspace and try again.'),
      );
    } catch (reason) {
      if (
        reason instanceof SettledImportRejectionError &&
        pendingCopyOp?.operationId === operationId
      ) {
        pendingCopyOp = null;
      }
      if (!alive || myLoadGen !== loadGeneration) return;
      batch(() => {
        importing.set(false);
        actionError.set(renderText(errorText(reason, 'Could not import conversation.')));
      });
    }
  };

  const openExistingImported = async () => {
    const importedId = selectedItem()?.entry.importedSessionId;
    if (!importedId || actionBusy()) return;
    const opener = callbacks?.openSession?.();
    if (!opener) {
      actionError.set(tr('Could not open the conversation.'));
      return;
    }
    const myLoadGen = loadGeneration;
    batch(() => {
      openingSession.set(true);
      actionError.set('');
    });
    try {
      const opened = await opener(importedId);
      if (!alive || myLoadGen !== loadGeneration) return;
      batch(() => {
        openingSession.set(false);
        if (!opened) {
          actionError.set(tr('Could not open the conversation.'));
        }
      });
    } catch (reason) {
      if (!alive || myLoadGen !== loadGeneration) return;
      batch(() => {
        openingSession.set(false);
        actionError.set(renderText(errorText(reason, 'Could not open the conversation.')));
      });
    }
  };

  const togglePreviewIndex = (idx: number) => {
    const next = new Set(expandedPreviewIndices());
    if (next.has(idx)) next.delete(idx);
    else next.add(idx);
    expandedPreviewIndices.set(next);
  };

  const openWorkspaceChooser = () => {
    if (actionBusy()) return;
    if (canUseNativeFolderPicker(host)) {
      const myLoadGen = loadGeneration;
      pickingFolder.set(true);
      actionError.set('');
      void chooseNativeFolder(host.wslDistro)
        .then((path) => {
          if (!path || !alive || myLoadGen !== loadGeneration) return;
          setManualWorkspacePath(path);
        })
        .catch((reason) => {
          if (alive && myLoadGen === loadGeneration) {
            actionError.set(
              renderText(
                errorText(
                  reason,
                  'This folder is unavailable or cannot be opened. Choose another location or retry.',
                ),
              ),
            );
          }
        })
        .finally(() => {
          if (alive) pickingFolder.set(false);
        });
      return;
    }
    pickerOverlay.set({ kind: 'workspace', instance: ++pickerCounter });
  };

  const openSourceChooser = (tool: ImportToolKind) => {
    if (busy() || loadingSources()) return;
    if (canUseNativeFolderPicker(host)) {
      const myLoadGen = loadGeneration;
      pickingFolder.set(true);
      sourceMutationError.set('');
      void chooseNativeFolder(host.wslDistro)
        .then((path) => {
          if (!alive) return;
          pickingFolder.set(false);
          if (!path || myLoadGen !== loadGeneration) return;
          void addSourceFolder(tool, path);
        })
        .catch((reason) => {
          if (!alive) return;
          pickingFolder.set(false);
          if (myLoadGen === loadGeneration) {
            sourceMutationError.set(
              renderText(
                errorText(
                  reason,
                  'This folder is unavailable or cannot be opened. Choose another location or retry.',
                ),
              ),
            );
          }
        });
      return;
    }
    pickerOverlay.set({ kind: 'source', tool, instance: ++pickerCounter });
  };

  const applyPageTarget = (target: ImportSettingsPageTarget) => {
    if (searchTimer !== null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    if (target.section === 'sources') {
      catalogGeneration += 1;
      batch(() => {
        filterPopoverOpen.set(false);
        pickerOverlay.set(null);
        managingSources.set(true);
        loadingCatalog.set(false);
        loadingMore.set(false);
        sourceMutationError.set('');
      });
      return;
    }
    const wasManaging = untracked(managingSources);
    const nextCwd = target.cwd !== undefined ? target.cwd : null;
    const hasSources = untracked(sources).length > 0;
    const filtersChanged =
      untracked(toolFilter) !== 'all' ||
      untracked(searchText) !== '' ||
      untracked(cwdFilter) !== nextCwd ||
      untracked(includeArchived) !== false;
    workspaceFromTarget = Boolean(target.workspacePath);
    if (!hasSources) {
      sourcesDirty = false;
    }
    batch(() => {
      filterPopoverOpen.set(false);
      pickerOverlay.set(null);
      managingSources.set(false);
      narrowStep.set('list');
      toolFilter.set('all');
      searchDraft.set('');
      searchText.set('');
      cwdFilter.set(nextCwd);
      cwdDraft.set(nextCwd ?? '');
      includeArchived.set(false);
      manualWorkspacePath.set(target.workspacePath ?? null);
      if (!hasSources) {
        items.set([]);
        cursors.set(new Map());
        catalogError.set('');
        loadMoreError.set('');
        clearPreviewSelection();
      }
    });
    if (
      hasSources &&
      !filtersChanged &&
      wasManaging &&
      active() &&
      !untracked(loadingSources) &&
      (sourcesDirty || untracked(items).length === 0)
    ) {
      void fetchCatalogPage(true);
    }
  };

  const activate = () => {
    void loadProjects();
    if (!probedOnce) {
      void loadSourcesAndCatalog(true);
      return;
    }
    if (!untracked(loadingSources)) {
      void loadSourcesAndCatalog(false);
    }
  };

  const deactivate = () => {
    if (searchTimer !== null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
    loadGeneration += 1;
    catalogGeneration += 1;
    previewGeneration += 1;
    projectsGeneration += 1;
    workspaceFromTarget = false;
    batch(() => {
      filterPopoverOpen.set(false);
      pickerOverlay.set(null);
      managingSources.set(false);
      narrowStep.set('list');
      manualWorkspacePath.set(null);
      importing.set(false);
      openingSession.set(false);
      pickingFolder.set(false);
      sourceMutationBusy.set(false);
      loadingSources.set(false);
      loadingCatalog.set(false);
      loadingMore.set(false);
      loadingPreview.set(false);
      loadingMorePreview.set(false);
    });
  };

  const refresh = () => {
    if (!active() || untracked(busy) || untracked(pickerOverlay)) return;
    void loadProjects();
    if (
      !untracked(managingSources) &&
      !untracked(loadingSources) &&
      untracked(sources).length > 0
    ) {
      void fetchCatalogPage(true);
    }
  };

  const nested = () => managingSources() || (narrowLayout() && narrowStep() === 'preview');

  const navigation = () =>
    managingSources()
      ? 'sources'
      : narrowLayout() && narrowStep() === 'preview'
        ? 'preview'
        : 'list';

  const back = (): boolean => {
    if (busy()) return false;
    if (pickerOverlay()) {
      pickerOverlay.set(null);
      return false;
    }
    if (managingSources()) {
      finishSourcesManagement();
      return false;
    }
    if (narrowLayout() && narrowStep() === 'preview') {
      narrowStep.set('list');
      return false;
    }
    return true;
  };

  const returnToRoot = () => {
    if (busy()) return;
    pickerOverlay.set(null);
    if (managingSources()) finishSourcesManagement();
    narrowStep.set('list');
  };

  const title = () => (managingSources() ? tr('Conversation sources') : tr('Import'));

  const backLabel = () => tr('Back from import settings');

  const busy = () => importing() || openingSession() || sourceMutationBusy() || pickingFolder();

  const headerAction = () =>
    managingSources()
      ? null
      : {
          label: tr('Sources…'),
          run: openSources,
          disabled: busy() || loadingSources(),
        };

  return {
    host,
    queryDirectories,
    narrowLayout,
    narrowStep,
    sources,
    loadingSources,
    sourcesError,
    managingSources,
    openCodeDbName,
    sourceMutationBusy,
    sourceMutationError,
    projects,
    toolFilter,
    searchDraft,
    searchText,
    cwdFilter,
    cwdDraft,
    includeArchived,
    filterPopoverOpen,
    items,
    loadingCatalog,
    loadingMore,
    catalogError,
    loadMoreError,
    selectedKey,
    selectedItem,
    preview,
    previewItems,
    loadingPreview,
    loadingMorePreview,
    previewError,
    previewMoreError,
    expandedPreviewIndices,
    titleDraft,
    titleEditedByUser,
    manualWorkspacePath,
    targetWorkspacePath,
    importing,
    openingSession,
    actionBusy,
    changedNotice,
    actionError,
    pickerOverlay,
    now,
    configuredTools,
    groupedItems,
    hasMoreCatalog,
    hasActiveFilters,
    commitCwdDraft,
    selectProjectCwd,
    setManualWorkspacePath,
    clearCwdFilter,
    onSearchDraftChange,
    clearSearch,
    clearAllFilters,
    selectEntry,
    fetchCatalogPage,
    loadSourcesAndCatalog,
    loadMorePreview,
    addSourceFolder,
    removeSource,
    openSources,
    finishSourcesManagement,
    runImportCopy,
    openExistingImported,
    togglePreviewIndex,
    openWorkspaceChooser,
    openSourceChooser,
    applyPageTarget,
    activate,
    deactivate,
    refresh,
    nested,
    navigation,
    back,
    returnToRoot,
    title,
    backLabel,
    busy,
    headerAction,
  };
}

export type ImportSettingsOwner = ReturnType<typeof createImportSettings>;
