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
import {
  batch,
  cleanup,
  computed,
  effect,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import { Input, Switch } from 'nsh/base';
import type {
  AgentDirectories,
  AgentImportChange,
  AgentImportPreview,
  AgentImportPreviewItem,
  AgentImportResult,
  AgentImportSource,
  AgentImportsPage,
  AgentImportsRead,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { WorkspaceBrowserFleet } from './ComputerFilterPopover';
import { InlineCallout } from './Feedback';
import { useHost } from './host';
import { Icon } from './Icon';
import {
  buildImportLocation,
  formatImportBytes,
  formatImportToolPreview,
  groupImportEntries,
  IMPORT_TOOLS,
  importEntryKey,
  importToolSpec,
  mergeCatalogItems,
  probeDefaultImportSources,
  type ImportBackendClient,
  type ImportCatalogItem,
  type ImportTimeBucket,
  type ImportToolFilter,
  type ImportToolKind,
} from './importConversationCore';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import { ModalDialog } from './ModalDialog';
import { pathBasename } from './pathUtils';
import { mutateRoot, rootClient, type RootClient } from './rootClient';
import { rootWrite } from './rootWrites';
import type { RootInfo } from './scopedRoots';
import { unwrapControlReceipt } from './sessionLifecycle';
import { formatSidebarRelativeTime, isValidRelativeTimestamp } from './sidebarRelativeTime';
import { errorText, renderText } from './text';
import {
  ActionButton,
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  controlStyle,
  fieldBoxStyle,
  floatingStyle,
  fontSizes,
  fontWeights,
  inputBorderRadius,
  inputTextStyle,
  lineWidth,
  menuRowStyle,
  radius,
  sectionHeaderTextStyle,
  selectedRowStyle,
  sheetStyle,
  singleLineText,
  stateLayer,
  textTooltip,
  titleTextStyle,
} from './ui';
import { Popover } from './Workbench';
import { WorkspacePicker } from './WorkspacePicker';

export interface ImportConversationProjectOption {
  readonly id: string;
  readonly name: string;
  readonly path: string;
}

export interface ImportConversationDialogProps {
  readonly initialCwd?: string;
  readonly initialWorkspacePath?: string;
  readonly initialRootId?: string;
  readonly projects?: readonly ImportConversationProjectOption[];
  readonly fleet?: WorkspaceBrowserFleet;
  readonly onOpenSession: (
    sessionId: string,
    rootId: string | null,
    focusComposer: boolean,
  ) => void;
  readonly close: () => void;
}

type PickerOverlay =
  | { kind: 'workspace'; instance: number }
  | { kind: 'source'; tool: ImportToolKind; instance: number };

const SEARCH_DEBOUNCE_MS = 200;

function bucketLabel(bucket: ImportTimeBucket): string {
  switch (bucket) {
    case 'today':
      return tr('Today');
    case 'yesterday':
      return tr('Yesterday');
    case 'this_week':
      return tr('This week');
    case 'earlier':
      return tr('Earlier');
  }
}

function sourcePathsSignature(list: readonly AgentImportSource[]): string {
  return JSON.stringify(list.map((s) => [s.id, s.path, s.location]));
}

export function ImportConversationDialog(props: ImportConversationDialogProps) {
  const host = useHost();
  const surfaceRootId = () => host.rootId ?? null;
  const connectedRoots = computed<readonly RootInfo[]>(() => {
    const fleet = props.fleet;
    if (!fleet) return [];
    return fleet.roots().filter((root) => root.connected && root.endpoints.includes('agent'));
  });
  const initialRoot = () => {
    const requested = props.initialRootId;
    if (requested && connectedRoots().some((r) => r.rootId === requested)) return requested;
    const filter = props.fleet?.computerFilter();
    if (filter && connectedRoots().some((r) => r.rootId === filter)) return filter;
    const active = props.fleet?.activeRootId();
    if (active && connectedRoots().some((r) => r.rootId === active)) return active;
    return surfaceRootId();
  };

  const targetRootId = signal<string | null>(initialRoot());
  const activeRoot = computed<RootInfo | null>(() => {
    const id = targetRootId();
    if (!id) return null;
    return connectedRoots().find((r) => r.rootId === id) ?? null;
  });
  const isRemoteRoot = () => {
    const id = targetRootId();
    return Boolean(id && id !== surfaceRootId());
  };
  const showComputerSwitcher = () => connectedRoots().length > 1 || isRemoteRoot();
  const sameRootProjects = computed<readonly ImportConversationProjectOption[]>(() =>
    targetRootId() === surfaceRootId() ? (props.projects ?? []) : [],
  );

  const backendClient = (rootId: string | null): ImportBackendClient => {
    const useRemote = Boolean(rootId && rootId !== surfaceRootId());
    return {
      importDirectories: (input: AgentDirectories) =>
        useRemote
          ? rootClient(rootId!).query('agent', 'importDirectories', input)
          : host.query('agent', 'importDirectories', input),
      imports: (input: AgentImportsRead) =>
        useRemote
          ? rootClient(rootId!).query('agent', 'imports', input)
          : host.query('agent', 'imports', input),
      mutate: async (input: AgentImportChange, options?: { readonly operationId?: string }) => {
        if (useRemote) {
          const reply = await mutateRoot(rootWrite(rootId!, 'import', input, options?.operationId));
          if (reply.kind === 'rejected') throw new Error(reply.error);
          return reply.value;
        }
        return unwrapControlReceipt(
          'import',
          (await host.mutation('agent', 'import', input)).reply,
        ) as AgentImportResult;
      },
    };
  };

  const queryForTarget = (): RootClient['query'] => {
    const id = targetRootId();
    if (id && id !== surfaceRootId()) {
      return rootClient(id).query;
    }
    return host.query;
  };

  const importDirQueryForTarget = (): RootClient['query'] => {
    const base = queryForTarget();
    return ((endpoint: 'agent' | 'settings', method: string, input: unknown) => {
      if (endpoint === 'agent' && method === 'directories') {
        return base('agent', 'importDirectories', input as AgentDirectories);
      }
      return (base as (e: string, m: string, i: unknown) => Promise<unknown>)(
        endpoint,
        method,
        input,
      );
    }) as RootClient['query'];
  };

  const narrowLayout = () => platform.idiom === 'terminal' || windowSize().width < 680;
  const narrowStep = signal<'list' | 'preview'>('list');

  const revision = signal(0);
  const sources = signal<readonly AgentImportSource[]>([]);
  const loadingSources = signal(true);
  const sourcesError = signal('');
  const managingSources = signal(false);
  const openCodeDbName = signal('opencode.db');
  const sourceMutationBusy = signal(false);
  const sourceMutationError = signal('');

  const toolFilter = signal<ImportToolFilter>('all');
  const searchDraft = signal('');
  const searchText = signal('');
  const cwdFilter = signal<string | null>(props.initialCwd?.trim() || null);
  const cwdDraft = signal(props.initialCwd?.trim() || '');
  const includeArchived = signal(false);
  const filterPopoverOpen = signal(false);
  const computerPopoverOpen = signal(false);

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
  const manualWorkspacePath = signal<string | null>(props.initialWorkspacePath?.trim() || null);
  const targetWorkspacePath = computed<string | null>(() => {
    const manual = manualWorkspacePath();
    if (manual) return manual;
    const fromPreview = preview()?.cwd?.trim();
    if (fromPreview) return fromPreview;
    const fromEntry = selectedItem()?.entry.cwd?.trim();
    if (fromEntry) return fromEntry;
    const fromCwd = cwdFilter()?.trim();
    if (fromCwd) return fromCwd;
    return sameRootProjects()[0]?.path ?? null;
  });

  const importing = signal(false);
  const changedNotice = signal(false);
  const actionError = signal('');

  let pickerCounter = 0;
  const pickerOverlay = signal<PickerOverlay | null>(null);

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
  let rootGeneration = 0;
  let catalogGeneration = 0;
  let previewGeneration = 0;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingCopyOp: { intentKey: string; operationId: string } | null = null;

  cleanup(() => {
    alive = false;
    pendingCopyOp = null;
    if (searchTimer !== null) {
      clearTimeout(searchTimer);
      searchTimer = null;
    }
  });

  const commitCwdDraft = () => {
    const next = cwdDraft().trim() || null;
    if (cwdFilter() !== next) {
      cwdFilter.set(next);
    }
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

  const loadPreviewForItem = async (
    item: ImportCatalogItem,
    options?: {
      keepTitle?: boolean;
      clearOnError?: boolean;
      rootGen?: number;
      changedRetryDepth?: number;
    },
  ) => {
    const myRootGen = options?.rootGen ?? rootGeneration;
    const myPreviewGen = ++previewGeneration;
    const currentRev = untracked(revision);
    const client = backendClient(untracked(targetRootId));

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
      if (!alive || myRootGen !== rootGeneration || myPreviewGen !== previewGeneration) return;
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
            if (!alive || myRootGen !== rootGeneration || myPreviewGen !== previewGeneration)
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
                rootGen: myRootGen,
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
      if (!alive || myRootGen !== rootGeneration || myPreviewGen !== previewGeneration) return;
      failPreview(renderText(errorText(reason, 'Could not load conversation preview.')));
    }
  };

  const loadMorePreview = async () => {
    const currentPreview = preview();
    const item = selectedItem();
    if (!currentPreview || !item || currentPreview.next === null || loadingMorePreview()) return;
    const myRootGen = rootGeneration;
    const myPreviewGen = previewGeneration;
    const client = backendClient(untracked(targetRootId));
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
      if (!alive || myRootGen !== rootGeneration || myPreviewGen !== previewGeneration) return;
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
            rootGen: myRootGen,
          });
        }
        return;
      }
      batch(() => {
        loadingMorePreview.set(false);
        previewMoreError.set(tr('Could not load more messages.'));
      });
    } catch (reason) {
      if (!alive || myRootGen !== rootGeneration || myPreviewGen !== previewGeneration) return;
      batch(() => {
        loadingMorePreview.set(false);
        previewMoreError.set(renderText(errorText(reason, 'Could not load more messages.')));
      });
    }
  };

  const selectEntry = (item: ImportCatalogItem, openPreviewOnNarrow = true) => {
    if (importing()) return;
    selectedKey.set(item.key);
    if (openPreviewOnNarrow && narrowLayout()) {
      narrowStep.set('preview');
    }
    void loadPreviewForItem(item);
  };

  const fetchCatalogPage = async (reset: boolean, options?: { changedRetryDepth?: number }) => {
    const myRootGen = rootGeneration;
    const myCatalogGen = reset ? ++catalogGeneration : catalogGeneration;
    const currentSources = untracked(activeSources);
    const currentRev = untracked(revision);
    const client = backendClient(untracked(targetRootId));
    const queryText = untracked(searchText);
    const queryCwd = untracked(cwdFilter);
    const archived = untracked(includeArchived);
    const prevCursors = reset ? new Map<string, string | null>() : new Map(untracked(cursors));

    if (currentSources.length === 0) {
      batch(() => {
        items.set([]);
        cursors.set(new Map());
        loadingCatalog.set(false);
        loadingMore.set(false);
        catalogError.set('');
        loadMoreError.set('');
        selectedKey.set(null);
        preview.set(null);
        previewItems.set([]);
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

    if (!alive || myRootGen !== rootGeneration || myCatalogGen !== catalogGeneration) return;

    if (changedSourceIds.length > 0) {
      // Only retry catalog once if authoritative Sources revision or saved paths
      // actually changed; stop immediately on persistent per-source drift (e.g. symlink).
      if ((options?.changedRetryDepth ?? 0) < 1) {
        try {
          const latest = await client.imports({ kind: 'sources' });
          if (!alive || myRootGen !== rootGeneration || myCatalogGen !== catalogGeneration) return;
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
      selectedKey.set(nextSelected?.key ?? null);
      if (!nextSelected) {
        preview.set(null);
        previewItems.set([]);
        previewError.set('');
        previewMoreError.set('');
        changedNotice.set(false);
      }
    });

    if (nextSelected && (nextSelected.key !== previousKey || previewRevisionStale)) {
      void loadPreviewForItem(nextSelected, {
        keepTitle: previewRevisionStale,
        rootGen: myRootGen,
      });
    }
  };

  const loadSourcesAndCatalog = async (allowProbe: boolean) => {
    const myRootGen = ++rootGeneration;
    pendingCopyOp = null;
    const client = backendClient(untracked(targetRootId));
    batch(() => {
      importing.set(false);
      sourceMutationBusy.set(false);
      loadingSources.set(true);
      loadingCatalog.set(false);
      loadingMore.set(false);
      loadingPreview.set(false);
      loadingMorePreview.set(false);
      sourcesError.set('');
      catalogError.set('');
      loadMoreError.set('');
      sourceMutationError.set('');
      changedNotice.set(false);
      actionError.set('');
      items.set([]);
      cursors.set(new Map());
      selectedKey.set(null);
      preview.set(null);
      previewItems.set([]);
      previewError.set('');
      previewMoreError.set('');
      narrowStep.set('list');
    });

    try {
      const page: AgentImportsPage = await client.imports({ kind: 'sources' });
      if (!alive || myRootGen !== rootGeneration) return;
      if (page.kind !== 'sources') {
        batch(() => {
          loadingSources.set(false);
          sourcesError.set(tr('Conversation sources are unavailable on this computer.'));
        });
        return;
      }

      let currentRev = page.revision;
      let currentSources: readonly AgentImportSource[] = page.sources;

      if (allowProbe && currentSources.length === 0) {
        const probed = await probeDefaultImportSources(
          client,
          currentRev,
          () => alive && myRootGen === rootGeneration,
        );
        if (!alive || myRootGen !== rootGeneration) return;
        currentRev = probed.revision;
        currentSources = probed.sources;
      }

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

      if (currentSources.length > 0) {
        void fetchCatalogPage(true);
      }
    } catch (reason) {
      if (!alive || myRootGen !== rootGeneration) return;
      batch(() => {
        loadingSources.set(false);
        sourcesError.set(renderText(errorText(reason, 'Could not load conversation sources.')));
      });
    }
  };

  void loadSourcesAndCatalog(true);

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
    if (!untracked(loadingSources) && untracked(sources).length > 0) {
      void fetchCatalogPage(true);
    }
  });

  const switchComputer = (nextRootId: string) => {
    computerPopoverOpen.set(false);
    if (importing() || targetRootId() === nextRootId) return;
    pendingCopyOp = null;
    batch(() => {
      targetRootId.set(nextRootId);
      toolFilter.set('all');
      cwdFilter.set(null);
      cwdDraft.set('');
      manualWorkspacePath.set(null);
      managingSources.set(false);
      changedNotice.set(false);
      actionError.set('');
      catalogError.set('');
      loadMoreError.set('');
      previewError.set('');
      previewMoreError.set('');
      sourceMutationBusy.set(false);
      sourceMutationError.set('');
    });
    void loadSourcesAndCatalog(true);
  };

  const addSourceFolder = async (tool: ImportToolKind, folderPath: string) => {
    if (importing()) return;
    const myRootGen = rootGeneration;
    const client = backendClient(untracked(targetRootId));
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
      if (!alive || myRootGen !== rootGeneration) return;
      if (result.kind === 'sources') {
        batch(() => {
          revision.set(result.revision);
          sources.set(result.sources);
          sourceMutationBusy.set(false);
          changedNotice.set(false);
          catalogError.set('');
          loadMoreError.set('');
          loadingCatalog.set(false);
          loadingMore.set(false);
          if (!untracked(managingSources)) {
            void fetchCatalogPage(true);
          }
        });
        return;
      }
      sourceMutationBusy.set(false);
      if (result.kind === 'changed') {
        void loadSourcesAndCatalog(false);
        return;
      }
      sourceMutationError.set(tr('Could not add this folder. Check that the path is accessible.'));
    } catch (reason) {
      if (!alive || myRootGen !== rootGeneration) return;
      batch(() => {
        sourceMutationBusy.set(false);
        sourceMutationError.set(renderText(errorText(reason, 'Could not add this folder.')));
      });
    }
  };

  const removeSource = async (id: string) => {
    if (importing()) return;
    const myRootGen = rootGeneration;
    const client = backendClient(untracked(targetRootId));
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
      if (!alive || myRootGen !== rootGeneration) return;
      if (result.kind === 'sources') {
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
      if (!alive || myRootGen !== rootGeneration) return;
      batch(() => {
        sourceMutationBusy.set(false);
        sourceMutationError.set(renderText(errorText(reason, 'Could not remove this source.')));
      });
    }
  };

  const finishSourcesManagement = () => {
    batch(() => {
      managingSources.set(false);
      sourceMutationError.set('');
      changedNotice.set(false);
      catalogError.set('');
      loadMoreError.set('');
    });
    if (sources().length > 0) {
      void fetchCatalogPage(true);
    } else {
      items.set([]);
      selectedKey.set(null);
      preview.set(null);
      previewItems.set([]);
      previewError.set('');
      previewMoreError.set('');
    }
  };

  const runImportCopy = async () => {
    const currentPreview = preview();
    const item = selectedItem();
    const workspacePath = targetWorkspacePath();
    if (!currentPreview || !item || !workspacePath || importing()) return;

    const myRootGen = rootGeneration;
    const currentRootId = untracked(targetRootId);
    const client = backendClient(currentRootId);
    const title =
      titleDraft().trim() ||
      currentPreview.title ||
      item.entry.title ||
      tr('Imported conversation');

    // Reuse the pending operationId across retries for the exact same copy intent
    // so an interrupted remote RPC reconciles idempotently without duplicate sessions.
    const intentKey = JSON.stringify([
      currentRootId,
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
      if (!alive || myRootGen !== rootGeneration) return;
      if (result.kind === 'imported') {
        pendingCopyOp = null;
        importing.set(false);
        props.close();
        props.onOpenSession(result.session.id, currentRootId, true);
        return;
      }
      importing.set(false);
      if (result.kind === 'changed') {
        pendingCopyOp = null;
        if (untracked(selectedKey) === item.key) {
          changedNotice.set(true);
          void loadPreviewForItem(item, {
            keepTitle: true,
            clearOnError: true,
            rootGen: myRootGen,
          });
        }
        return;
      }
      if (result.kind === 'invalid') {
        pendingCopyOp = null;
      }
      actionError.set(
        result.kind === 'invalid'
          ? tr('This conversation could not be imported.')
          : tr('Import is temporarily unavailable. Check the target workspace and try again.'),
      );
    } catch (reason) {
      if (!alive || myRootGen !== rootGeneration) return;
      batch(() => {
        importing.set(false);
        actionError.set(renderText(errorText(reason, 'Could not import conversation.')));
      });
    }
  };

  const openExistingImported = () => {
    const importedId = selectedItem()?.entry.importedSessionId;
    if (!importedId || importing()) return;
    props.close();
    props.onOpenSession(importedId, targetRootId(), true);
  };

  const cancelDialog = () => {
    if (importing() || pickerOverlay()) return;
    if (managingSources()) {
      finishSourcesManagement();
      return;
    }
    props.close();
  };

  const togglePreviewIndex = (idx: number) => {
    const next = new Set(expandedPreviewIndices());
    if (next.has(idx)) next.delete(idx);
    else next.add(idx);
    expandedPreviewIndices.set(next);
  };

  const openWorkspaceChooser = () => {
    if (importing()) return;
    pickerOverlay.set({ kind: 'workspace', instance: ++pickerCounter });
  };

  const openSourceChooser = (tool: ImportToolKind) => {
    if (importing() || sourceMutationBusy()) return;
    pickerOverlay.set({ kind: 'source', tool, instance: ++pickerCounter });
  };

  const renderAddToolButtons = () => (
    <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8, justifyContent: 'center' }}>
      <Each of={IMPORT_TOOLS} key={(tool) => tool.kind}>
        {(tool) => (
          <Button
            surface="subtle"
            disabled={importing() || sourceMutationBusy()}
            accessibilityLabel={tr('Add {tool} folder…', { tool: tool().label })}
            onPress={() => openSourceChooser(tool().kind)}
            style={{
              ...controlStyle(),
              height: 32,
              paddingHorizontal: 12,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
            }}
          >
            <Icon name="folder" size={14} color={C.muted} />
            <Text
              style={{
                fontSize: fontSizes.secondary,
                color: C.text,
                fontWeight: fontWeights.medium,
              }}
            >
              {tr('{tool}…', { tool: tool().label })}
            </Text>
          </Button>
        )}
      </Each>
    </View>
  );

  const renderPreviewMessage = (item: AgentImportPreviewItem) => {
    if (item.kind === 'user') {
      return (
        <View
          style={{
            ...sheetStyle(12),
            paddingHorizontal: 12,
            paddingVertical: 10,
            gap: 4,
          }}
        >
          <Text
            style={{ fontSize: fontSizes.small, color: C.muted, fontWeight: fontWeights.medium }}
          >
            {tr('You')}
          </Text>
          <Text style={[{ ...bodyTextStyle, color: C.text }, { userSelect: 'text' }]}>
            {item.text}
            {item.truncated ? '…' : ''}
          </Text>
        </View>
      );
    }

    if (item.kind === 'assistant') {
      return (
        <View style={{ paddingHorizontal: 2, gap: 4 }}>
          <Text
            style={{ fontSize: fontSizes.small, color: C.muted, fontWeight: fontWeights.medium }}
          >
            {tr('Assistant')}
          </Text>
          <Text style={[{ ...bodyTextStyle, color: C.text }, { userSelect: 'text' }]}>
            {item.text}
            {item.truncated ? '…' : ''}
          </Text>
        </View>
      );
    }

    if (item.kind === 'tool_call' || item.kind === 'tool_result') {
      const expanded = () => expandedPreviewIndices().has(item.index);
      const label = item.kind === 'tool_call' ? tr('Tool call') : tr('Tool result');
      const display = formatImportToolPreview(item.kind, item.text);
      return (
        <View style={{ gap: 4 }}>
          <Button
            surface="subtle"
            accessibilityLabel={label}
            onPress={() => togglePreviewIndex(item.index)}
            style={{
              height: 30,
              paddingHorizontal: 10,
              borderRadius: radius(8),
              backgroundColor: C.card,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <Icon name={expanded() ? 'down' : 'right'} size={13} color={C.muted} />
            <Icon name="code" size={13} color={C.muted} />
            <Text
              style={{
                fontSize: fontSizes.small,
                color: C.secondary,
                fontWeight: fontWeights.medium,
              }}
            >
              {label}
            </Text>
            <Text style={{ ...singleLineText, flex: 1, fontSize: fontSizes.small, color: C.muted }}>
              {display.snippet}
            </Text>
          </Button>
          <If when={expanded()}>
            <View
              style={{
                backgroundColor: C.card,
                borderRadius: radius(8),
                padding: 10,
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
              }}
            >
              <Text
                style={[
                  { ...codeTextStyle, fontSize: fontSizes.small, color: C.secondary },
                  { userSelect: 'text' },
                ]}
              >
                {display.body}
                {item.truncated ? '…' : ''}
              </Text>
            </View>
          </If>
        </View>
      );
    }

    return (
      <View style={{ paddingHorizontal: 2 }}>
        <Text style={{ ...captionTextStyle, color: C.muted }}>
          {item.text}
          {item.truncated ? '…' : ''}
        </Text>
      </View>
    );
  };

  const renderListPane = () => (
    <View
      style={{
        width: narrowLayout() ? '100%' : 316,
        flex: narrowLayout() ? 1 : undefined,
        flexShrink: 0,
        minHeight: 0,
        borderRightWidth: narrowLayout() ? 0 : lineWidth(),
        borderRightColor: C.lineSoft,
      }}
    >
      <If
        when={!loadingCatalog() || items().length > 0}
        else={
          <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 }}>
            <LoadingIndicator label={tr('Loading conversations…')} />
          </View>
        }
      >
        <If
          when={items().length > 0}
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
              <Text style={{ ...captionTextStyle, color: C.muted, textAlign: 'center' }}>
                {catalogError() || tr('No matching conversations.')}
              </Text>
              <If when={Boolean(searchText()) || hasActiveFilters()}>
                <ActionButton
                  label={tr('Clear filters')}
                  tone="quiet"
                  onPress={() => {
                    clearSearch();
                    batch(() => {
                      cwdFilter.set(null);
                      cwdDraft.set('');
                      includeArchived.set(false);
                    });
                  }}
                />
              </If>
            </View>
          }
        >
          <Scroll
            style={{ flex: 1, minHeight: 0 }}
            onScroll={(event) => {
              const remaining = event.contentSize.height - event.size.height - event.offset.y;
              if (
                remaining <= 120 &&
                hasMoreCatalog() &&
                !loadingMore() &&
                !loadingCatalog() &&
                !loadMoreError()
              ) {
                void fetchCatalogPage(false);
              }
            }}
          >
            <View style={{ paddingVertical: 6 }}>
              <If when={Boolean(catalogError())}>
                <View style={{ paddingHorizontal: 10, paddingBottom: 6 }}>
                  <InlineCallout
                    tone="warning"
                    message={catalogError()}
                    onDismiss={() => catalogError.set('')}
                  />
                </View>
              </If>
              <Each of={groupedItems()} key={(group) => group.bucket}>
                {(group) => (
                  <View style={{ paddingBottom: 6 }}>
                    <Text
                      style={{
                        ...sectionHeaderTextStyle(),
                        paddingHorizontal: 14,
                        paddingTop: 8,
                        paddingBottom: 4,
                      }}
                    >
                      {bucketLabel(group().bucket)}
                    </Text>
                    <Each of={group().items} key={(item) => item.key}>
                      {(item) => {
                        const active = () => selectedKey() === item().key;
                        const spec = () => importToolSpec(item().tool);
                        const folder = () =>
                          item().entry.cwd ? pathBasename(item().entry.cwd!) : '';
                        const subtitle = () => {
                          const dir = folder();
                          if (toolFilter() === 'all') {
                            return dir ? spec().label + ' · ' + dir : spec().label;
                          }
                          return dir || spec().label;
                        };
                        return (
                          <Button
                            testID={'import-entry-' + item().entry.id}
                            surface="subtle"
                            selected={active()}
                            disabled={importing()}
                            accessibilityLabel={item().entry.title || tr('Untitled conversation')}
                            onPress={() => selectEntry(item())}
                            style={{
                              marginHorizontal: 6,
                              marginVertical: 1,
                              paddingHorizontal: 10,
                              paddingVertical: 8,
                              borderRadius: radius(8),
                              flexDirection: 'column',
                              alignItems: 'stretch',
                              gap: 3,
                              ...(active() ? selectedRowStyle() : {}),
                            }}
                          >
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 6,
                                minWidth: 0,
                              }}
                            >
                              <Text
                                style={{
                                  ...singleLineText,
                                  flex: 1,
                                  fontSize: fontSizes.secondary,
                                  fontWeight: active() ? fontWeights.medium : fontWeights.regular,
                                  color: C.text,
                                }}
                              >
                                {item().entry.title || tr('Untitled conversation')}
                              </Text>
                              <If when={Boolean(item().entry.importedSessionId)}>
                                <View
                                  style={{
                                    backgroundColor: C.cardRaised,
                                    borderRadius: radius(4),
                                    paddingHorizontal: 6,
                                    paddingVertical: 1,
                                    flexShrink: 0,
                                  }}
                                >
                                  <Text
                                    style={{
                                      fontSize: fontSizes.micro,
                                      color: C.muted,
                                      fontWeight: fontWeights.medium,
                                    }}
                                  >
                                    {tr('Imported')}
                                  </Text>
                                </View>
                              </If>
                            </View>
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 8,
                                minWidth: 0,
                              }}
                            >
                              <Text
                                style={{
                                  ...singleLineText,
                                  flex: 1,
                                  fontSize: fontSizes.small,
                                  color: C.muted,
                                }}
                              >
                                {subtitle()}
                              </Text>
                              <If when={isValidRelativeTimestamp(item().entry.updatedAt)}>
                                <Text
                                  style={{
                                    fontSize: fontSizes.small,
                                    color: C.muted,
                                    fontVariant: ['tabular-nums'],
                                    flexShrink: 0,
                                  }}
                                >
                                  {formatSidebarRelativeTime(
                                    item().entry.updatedAt!,
                                    now(),
                                    tr('now'),
                                  )}
                                </Text>
                              </If>
                            </View>
                          </Button>
                        );
                      }}
                    </Each>
                  </View>
                )}
              </Each>
              <If when={loadingMore()}>
                <View style={{ paddingVertical: 10, alignItems: 'center' }}>
                  <LoadingIndicator label={tr('Loading more…')} />
                </View>
              </If>
              <If when={Boolean(loadMoreError())}>
                <View
                  style={{
                    paddingHorizontal: 10,
                    paddingVertical: 8,
                    gap: 6,
                    alignItems: 'center',
                  }}
                >
                  <Text style={{ ...captionTextStyle, color: C.danger, textAlign: 'center' }}>
                    {loadMoreError()}
                  </Text>
                  <ActionButton
                    label={tr('Retry')}
                    tone="quiet"
                    onPress={() => void fetchCatalogPage(false)}
                  />
                </View>
              </If>
            </View>
          </Scroll>
        </If>
      </If>
    </View>
  );

  const renderPreviewPane = () => {
    const item = () => selectedItem();
    const currentPreview = () => preview();
    return (
      <View
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          backgroundColor: platform.idiom === 'terminal' ? C.surface : C.panel,
        }}
      >
        <If when={narrowLayout()}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              paddingHorizontal: 12,
              paddingVertical: 8,
              borderBottomWidth: lineWidth(),
              borderBottomColor: C.lineSoft,
            }}
          >
            <ActionButton label={tr('Back')} tone="quiet" onPress={() => narrowStep.set('list')} />
          </View>
        </If>
        <If
          when={item()}
          else={
            <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 }}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {tr('Select a conversation to preview.')}
              </Text>
            </View>
          }
        >
          <If
            when={!loadingPreview() || currentPreview()}
            else={
              <View
                style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 }}
              >
                <LoadingIndicator label={tr('Loading preview…')} />
              </View>
            }
          >
            <If
              when={currentPreview()}
              else={
                <View
                  style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 }}
                >
                  <Text style={{ ...captionTextStyle, color: C.danger }}>
                    {previewError() || tr('Could not load conversation preview.')}
                  </Text>
                </View>
              }
            >
              <View
                style={{
                  paddingHorizontal: 16,
                  paddingVertical: 12,
                  borderBottomWidth: lineWidth(),
                  borderBottomColor: C.lineSoft,
                  gap: 6,
                }}
              >
                <Input
                  testID="import-title-input"
                  accessibilityLabel={tr('Conversation title')}
                  value={titleDraft()}
                  readonly={importing()}
                  onChange={({ value }) => {
                    titleDraft.set(value);
                    titleEditedByUser.set(true);
                  }}
                  placeholder={tr('Untitled conversation')}
                  style={{
                    height: 32,
                    paddingHorizontal: 8,
                    color: C.text,
                    backgroundColor: C.background,
                    borderWidth: lineWidth(),
                    borderColor: C.lineSoft,
                    borderRadius: inputBorderRadius(),
                    fontSize: fontSizes.body,
                    fontWeight: fontWeights.medium,
                  }}
                  focusStyle={{ borderColor: C.line }}
                />
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, minWidth: 0 }}>
                  <Text
                    style={{
                      fontSize: fontSizes.small,
                      color: C.muted,
                      fontVariant: ['tabular-nums'],
                      flexShrink: 0,
                    }}
                  >
                    {tr('{tool} · {count} items · {size}', {
                      tool: importToolSpec(item()!.tool).label,
                      count: currentPreview()!.records,
                      size: formatImportBytes(currentPreview()!.bytes),
                    })}
                  </Text>
                  <If when={Boolean(currentPreview()!.cwd)}>
                    <Text
                      tooltip={textTooltip(() => currentPreview()!.cwd ?? '')}
                      style={{
                        ...singleLineText,
                        flex: 1,
                        fontSize: fontSizes.small,
                        color: C.muted,
                      }}
                    >
                      {currentPreview()!.cwd!}
                    </Text>
                  </If>
                </View>
                <If when={currentPreview()!.incompleteTail}>
                  <InlineCallout
                    tone="warning"
                    message={tr(
                      'The end of this source conversation is incomplete and was skipped.',
                    )}
                  />
                </If>
                <If when={changedNotice()}>
                  <InlineCallout
                    tone="warning"
                    message={tr(
                      'This conversation changed while previewing. The latest version is loaded—confirm again to import.',
                    )}
                  />
                </If>
                <If when={Boolean(previewError())}>
                  <InlineCallout
                    tone="danger"
                    message={previewError()}
                    onDismiss={() => previewError.set('')}
                  />
                </If>
                <If when={Boolean(actionError())}>
                  <InlineCallout
                    tone="danger"
                    message={actionError()}
                    onDismiss={() => actionError.set('')}
                  />
                </If>
              </View>
              <Scroll style={{ flex: 1, minHeight: 0 }}>
                <View style={{ padding: 16, gap: 12 }}>
                  <Each of={previewItems()} key={(msg) => String(msg.index)}>
                    {(msg) => renderPreviewMessage(msg())}
                  </Each>
                  <If when={Boolean(previewMoreError())}>
                    <InlineCallout
                      tone="danger"
                      message={previewMoreError()}
                      onDismiss={() => previewMoreError.set('')}
                    />
                  </If>
                  <If when={currentPreview()!.next !== null}>
                    <View style={{ alignItems: 'center', paddingTop: 4 }}>
                      <ActionButton
                        label={
                          loadingMorePreview() ? tr('Loading more…') : tr('Load more messages')
                        }
                        tone="quiet"
                        disabled={loadingMorePreview()}
                        onPress={() => void loadMorePreview()}
                      />
                    </View>
                  </If>
                </View>
              </Scroll>
            </If>
          </If>
        </If>
      </View>
    );
  };

  const renderSourcesManager = () => (
    <Scroll style={{ flex: 1, minHeight: 0 }}>
      <View style={{ padding: 16, gap: 16 }}>
        <View style={{ gap: 8 }}>
          <Text style={sectionHeaderTextStyle()}>{tr('Configured sources')}</Text>
          <If
            when={sources().length > 0}
            else={
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {tr('No folders added yet.')}
              </Text>
            }
          >
            <View style={{ ...sheetStyle(12), overflow: 'hidden' }}>
              <Each of={sources()} key={(source) => source.id}>
                {(source, idx) => (
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 10,
                      paddingHorizontal: 12,
                      paddingVertical: 10,
                      borderTopWidth: idx() > 0 ? lineWidth() : 0,
                      borderTopColor: C.lineSoft,
                    }}
                  >
                    <Icon name="folder" size={15} color={C.muted} />
                    <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                      <Text
                        style={{
                          fontSize: fontSizes.secondary,
                          color: C.text,
                          fontWeight: fontWeights.medium,
                        }}
                      >
                        {source().name}
                      </Text>
                      <Text
                        style={{ ...singleLineText, fontSize: fontSizes.small, color: C.muted }}
                      >
                        {source().path}
                      </Text>
                    </View>
                    <Button
                      surface="subtle"
                      disabled={sourceMutationBusy()}
                      accessibilityLabel={tr('Remove source {name}', { name: source().name })}
                      onPress={() => void removeSource(source().id)}
                      style={{
                        width: 28,
                        height: 28,
                        borderRadius: radius(8),
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Icon name="trash" size={14} color={C.muted} />
                    </Button>
                  </View>
                )}
              </Each>
            </View>
          </If>
        </View>
        <View style={{ gap: 8 }}>
          <Text style={sectionHeaderTextStyle()}>{tr('Add folder')}</Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <Text style={{ fontSize: fontSizes.small, color: C.muted }}>
              {tr('OpenCode database')}
            </Text>
            <Input
              accessibilityLabel={tr('OpenCode database filename')}
              value={openCodeDbName()}
              onChange={({ value }) => openCodeDbName.set(value)}
              placeholder="opencode.db"
              style={{
                width: 180,
                height: 28,
                paddingHorizontal: 8,
                color: C.text,
                backgroundColor: C.background,
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
                borderRadius: inputBorderRadius(),
                ...inputTextStyle,
                fontSize: fontSizes.small,
              }}
              focusStyle={{ borderColor: C.line }}
            />
          </View>
          <View style={{ alignItems: 'flex-start' }}>{renderAddToolButtons()}</View>
        </View>
        <If when={Boolean(sourceMutationError())}>
          <InlineCallout
            tone="danger"
            message={sourceMutationError()}
            onDismiss={() => sourceMutationError.set('')}
          />
        </If>
      </View>
    </Scroll>
  );

  const activePicker = () => pickerOverlay();

  return (
    <>
      <ModalDialog
        size="editor"
        height={600}
        accessibilityLabel={tr('Import conversation')}
        onCancel={cancelDialog}
        style={{
          maxWidth: 860,
          padding: 0,
          gap: 0,
          overflow: 'hidden',
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            paddingHorizontal: 16,
            paddingVertical: 12,
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.lineSoft,
            gap: 12,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10, minWidth: 0 }}>
            <Text style={{ ...titleTextStyle, color: C.text }}>
              {managingSources() ? tr('Conversation sources') : tr('Import conversation')}
            </Text>
            <If when={showComputerSwitcher() && !managingSources()}>
              <Popover
                open={computerPopoverOpen()}
                onOpenChange={({ open }) => {
                  if (open && importing()) return;
                  computerPopoverOpen.set(open);
                }}
                align="start"
                offset={4}
                margin={8}
                popupStyle={{ ...floatingStyle(), width: 220, padding: 4, gap: 2 }}
                trigger={
                  <Button
                    surface="subtle"
                    disabled={importing()}
                    accessibilityLabel={tr('Switch computer')}
                    onPress={() => {
                      if (!importing()) computerPopoverOpen.set(!computerPopoverOpen());
                    }}
                    style={{
                      ...controlStyle(),
                      minHeight: 28,
                      height: 28,
                      paddingVertical: 0,
                      paddingHorizontal: 10,
                      borderWidth: lineWidth(),
                      borderColor: C.lineSoft,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 6,
                    }}
                  >
                    <Text
                      style={{
                        fontSize: fontSizes.small,
                        color: C.secondary,
                        fontWeight: fontWeights.medium,
                      }}
                    >
                      {activeRoot()?.kind === 'local'
                        ? tr('This computer')
                        : (activeRoot()?.name ?? tr('This computer'))}
                    </Text>
                    <Icon name="down" size={12} color={C.muted} />
                  </Button>
                }
              >
                <Each of={connectedRoots()} key={(root) => root.rootId}>
                  {(root) => {
                    const selected = () => targetRootId() === root().rootId;
                    return (
                      <Button
                        surface="subtle"
                        selected={selected()}
                        accessibilityLabel={
                          root().kind === 'local' ? tr('This computer') : root().name
                        }
                        onPress={() => switchComputer(root().rootId)}
                        style={{
                          ...menuRowStyle(),
                          width: '100%',
                          justifyContent: 'space-between',
                        }}
                      >
                        <Text
                          style={{
                            ...singleLineText,
                            flex: 1,
                            fontSize: fontSizes.secondary,
                            color: C.text,
                          }}
                        >
                          {root().kind === 'local' ? tr('This computer') : root().name}
                        </Text>
                        <If when={selected()}>
                          <Icon name="check" size={14} color={C.accent} />
                        </If>
                      </Button>
                    );
                  }}
                </Each>
              </Popover>
            </If>
          </View>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <If
              when={managingSources()}
              else={
                <Button
                  testID="import-sources-button"
                  surface="subtle"
                  disabled={importing()}
                  accessibilityLabel={tr('Manage conversation sources')}
                  onPress={() => {
                    if (!importing()) managingSources.set(true);
                  }}
                  style={{
                    ...controlStyle(),
                    minHeight: 28,
                    height: 28,
                    paddingVertical: 0,
                    paddingHorizontal: 10,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                  }}
                >
                  <Icon name="folder" size={14} color={C.muted} />
                  <Text style={{ fontSize: fontSizes.small, color: C.secondary }}>
                    {tr('Sources…')}
                  </Text>
                </Button>
              }
            >
              <ActionButton label={tr('Done')} tone="quiet" onPress={finishSourcesManagement} />
            </If>
            <Button
              accessibilityLabel={tr('Close')}
              tooltip={textTooltip(() => tr('Close · Esc'))}
              disabled={importing()}
              onPress={cancelDialog}
              surface="subtle"
              style={{
                width: 32,
                height: 32,
                borderRadius: radius(8),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="close" color={C.muted} />
            </Button>
          </View>
        </View>

        <If when={!managingSources()} else={renderSourcesManager()}>
          <If
            when={!loadingSources()}
            else={
              <View
                style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 32 }}
              >
                <LoadingIndicator label={tr('Checking for local conversations…')} />
              </View>
            }
          >
            <If
              when={!sourcesError()}
              else={
                <View
                  style={{
                    flex: 1,
                    alignItems: 'center',
                    justifyContent: 'center',
                    padding: 32,
                    gap: 12,
                  }}
                >
                  <Text style={{ ...captionTextStyle, color: C.danger, textAlign: 'center' }}>
                    {sourcesError()}
                  </Text>
                  <ActionButton
                    label={tr('Retry')}
                    tone="quiet"
                    onPress={() => void loadSourcesAndCatalog(true)}
                  />
                </View>
              }
            >
              <If
                when={sources().length > 0}
                else={
                  <View
                    style={{
                      flex: 1,
                      alignItems: 'center',
                      justifyContent: 'center',
                      padding: 32,
                      gap: 12,
                    }}
                  >
                    <Icon name="folderOpen" size={24} color={C.muted} />
                    <Text
                      style={{
                        fontSize: fontSizes.body,
                        fontWeight: fontWeights.medium,
                        color: C.text,
                      }}
                    >
                      {tr('No conversation sources found')}
                    </Text>
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: C.muted,
                        textAlign: 'center',
                        maxWidth: 420,
                      }}
                    >
                      {tr(
                        'Choose a Claude Code, Codex, OpenCode, or Antigravity folder to browse and import conversations.',
                      )}
                    </Text>
                    {renderAddToolButtons()}
                    <If when={Boolean(sourceMutationError())}>
                      <InlineCallout
                        tone="danger"
                        message={sourceMutationError()}
                        onDismiss={() => sourceMutationError.set('')}
                      />
                    </If>
                  </View>
                }
              >
                <View
                  style={{
                    flexDirection: 'row',
                    flexWrap: 'wrap',
                    alignItems: 'center',
                    gap: 8,
                    paddingHorizontal: 16,
                    paddingVertical: 10,
                    borderBottomWidth: lineWidth(),
                    borderBottomColor: C.lineSoft,
                  }}
                >
                  <View
                    style={{
                      flexDirection: 'row',
                      flexWrap: 'wrap',
                      alignItems: 'center',
                      gap: 2,
                      padding: 2,
                      borderRadius: radius(8),
                      backgroundColor: C.card,
                    }}
                  >
                    <Button
                      surface={toolFilter() === 'all' ? 'bare' : 'subtle'}
                      selected={toolFilter() === 'all'}
                      disabled={importing()}
                      accessibilityLabel={tr('All tools')}
                      onPress={() => {
                        if (!importing()) toolFilter.set('all');
                      }}
                      style={{
                        height: 28,
                        paddingHorizontal: 10,
                        borderRadius: radius(6),
                        flexDirection: 'row',
                        alignItems: 'center',
                        backgroundColor: toolFilter() === 'all' ? C.sheet : 'transparent',
                      }}
                    >
                      <Text
                        style={{
                          fontSize: fontSizes.small,
                          fontWeight:
                            toolFilter() === 'all' ? fontWeights.medium : fontWeights.regular,
                          color: toolFilter() === 'all' ? C.text : C.secondary,
                        }}
                      >
                        {tr('All')}
                      </Text>
                    </Button>
                    <Each of={configuredTools()} key={(kind) => kind}>
                      {(kind) => {
                        const spec = () => importToolSpec(kind());
                        const active = () => toolFilter() === kind();
                        return (
                          <Button
                            testID={'import-tool-' + kind()}
                            surface={active() ? 'bare' : 'subtle'}
                            selected={active()}
                            disabled={importing()}
                            accessibilityLabel={spec().label}
                            onPress={() => {
                              if (!importing()) toolFilter.set(kind());
                            }}
                            style={{
                              height: 28,
                              paddingHorizontal: 10,
                              borderRadius: radius(6),
                              flexDirection: 'row',
                              alignItems: 'center',
                              backgroundColor: active() ? C.sheet : 'transparent',
                            }}
                          >
                            <Text
                              style={{
                                fontSize: fontSizes.small,
                                fontWeight: active() ? fontWeights.medium : fontWeights.regular,
                                color: active() ? C.text : C.secondary,
                              }}
                            >
                              {spec().label}
                            </Text>
                          </Button>
                        );
                      }}
                    </Each>
                  </View>

                  <View
                    style={{
                      ...fieldBoxStyle(),
                      flex: 1,
                      minWidth: 160,
                      height: 32,
                      flexDirection: 'row',
                      alignItems: 'center',
                      paddingHorizontal: 8,
                      gap: 6,
                    }}
                  >
                    <Icon name="search" size={14} color={C.muted} />
                    <Input
                      testID="import-search-input"
                      autoFocus={platform.idiom !== 'phone' && platform.idiom !== 'pad'}
                      readonly={importing()}
                      accessibilityLabel={tr('Search conversations')}
                      value={searchDraft()}
                      onChange={({ value }) => onSearchDraftChange(value)}
                      placeholder={tr('Search conversations…')}
                      style={{
                        flex: 1,
                        minWidth: 0,
                        height: 28,
                        color: C.text,
                        ...inputTextStyle,
                      }}
                    />
                    <If when={Boolean(searchDraft())}>
                      <Button
                        surface="subtle"
                        disabled={importing()}
                        accessibilityLabel={tr('Clear search')}
                        onPress={clearSearch}
                        style={{
                          width: 22,
                          height: 22,
                          borderRadius: radius(6),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon name="close" size={12} color={C.muted} />
                      </Button>
                    </If>
                  </View>

                  <Popover
                    open={filterPopoverOpen()}
                    onOpenChange={({ open }) => {
                      if (open && importing()) return;
                      if (!open) commitCwdDraft();
                      filterPopoverOpen.set(open);
                    }}
                    align="end"
                    offset={4}
                    margin={8}
                    popupStyle={{ ...floatingStyle(), width: 280, padding: 12, gap: 10 }}
                    trigger={
                      <Button
                        testID="import-filters-button"
                        surface="subtle"
                        disabled={importing()}
                        selected={filterPopoverOpen() || hasActiveFilters()}
                        accessibilityLabel={tr('Filters')}
                        onPress={() => {
                          if (importing()) return;
                          const next = !filterPopoverOpen();
                          if (!next) commitCwdDraft();
                          filterPopoverOpen.set(next);
                        }}
                        style={{
                          ...controlStyle(),
                          minHeight: 32,
                          height: 32,
                          paddingVertical: 0,
                          paddingHorizontal: 12,
                          borderWidth: lineWidth(),
                          borderColor: hasActiveFilters() ? C.line : C.lineSoft,
                          backgroundColor: hasActiveFilters()
                            ? stateLayer('selected')
                            : 'transparent',
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 6,
                        }}
                      >
                        <Icon
                          name="filter"
                          size={14}
                          color={hasActiveFilters() ? C.text : C.muted}
                        />
                        <Text
                          style={{
                            fontSize: fontSizes.small,
                            color: hasActiveFilters() ? C.text : C.secondary,
                            fontWeight: hasActiveFilters()
                              ? fontWeights.medium
                              : fontWeights.regular,
                          }}
                        >
                          {tr('Filters')}
                        </Text>
                        <If when={hasActiveFilters()}>
                          <View
                            style={{
                              width: 6,
                              height: 6,
                              borderRadius: 3,
                              backgroundColor: C.accent,
                            }}
                          />
                        </If>
                      </Button>
                    }
                  >
                    <View style={{ gap: 6 }}>
                      <Text style={sectionHeaderTextStyle()}>{tr('Project folder')}</Text>
                      <Button
                        surface="subtle"
                        selected={cwdFilter() === null}
                        accessibilityLabel={tr('All folders')}
                        onPress={() => {
                          batch(() => {
                            cwdFilter.set(null);
                            cwdDraft.set('');
                          });
                        }}
                        style={{
                          ...menuRowStyle(),
                          width: '100%',
                          justifyContent: 'space-between',
                        }}
                      >
                        <Text style={{ fontSize: fontSizes.secondary, color: C.text }}>
                          {tr('All folders')}
                        </Text>
                        <If when={cwdFilter() === null}>
                          <Icon name="check" size={14} color={C.accent} />
                        </If>
                      </Button>
                      <Each of={sameRootProjects()} key={(project) => project.id}>
                        {(project) => {
                          const active = () => cwdFilter() === project().path;
                          return (
                            <Button
                              surface="subtle"
                              selected={active()}
                              accessibilityLabel={project().name}
                              onPress={() => {
                                batch(() => {
                                  cwdFilter.set(project().path);
                                  cwdDraft.set(project().path);
                                });
                              }}
                              style={{
                                ...menuRowStyle(),
                                width: '100%',
                                justifyContent: 'space-between',
                              }}
                            >
                              <Text
                                style={{
                                  ...singleLineText,
                                  flex: 1,
                                  fontSize: fontSizes.secondary,
                                  color: C.text,
                                }}
                              >
                                {project().name}
                              </Text>
                              <If when={active()}>
                                <Icon name="check" size={14} color={C.accent} />
                              </If>
                            </Button>
                          );
                        }}
                      </Each>
                      <Input
                        accessibilityLabel={tr('Filter by folder path')}
                        value={cwdDraft()}
                        onChange={({ value }) => cwdDraft.set(value)}
                        onSubmit={commitCwdDraft}
                        onBlur={commitCwdDraft}
                        placeholder={tr('Folder path…')}
                        style={{
                          height: 30,
                          paddingHorizontal: 8,
                          color: C.text,
                          backgroundColor: C.background,
                          borderWidth: lineWidth(),
                          borderColor: C.lineSoft,
                          borderRadius: inputBorderRadius(),
                          ...inputTextStyle,
                          fontSize: fontSizes.small,
                        }}
                        focusStyle={{ borderColor: C.line }}
                      />
                    </View>
                    <View style={{ height: lineWidth(), backgroundColor: C.lineSoft }} />
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: 8,
                      }}
                    >
                      <Text style={{ fontSize: fontSizes.secondary, color: C.text }}>
                        {tr('Include archived')}
                      </Text>
                      <Switch
                        accessibilityLabel={tr('Include archived')}
                        checked={includeArchived()}
                        onChange={({ checked }) => includeArchived.set(checked)}
                      />
                    </View>
                  </Popover>
                </View>

                <If
                  when={!narrowLayout()}
                  else={
                    <View style={{ flex: 1, minHeight: 0, flexDirection: 'column' }}>
                      <If when={narrowStep() === 'list'} else={renderPreviewPane()}>
                        {renderListPane()}
                      </If>
                    </View>
                  }
                >
                  <View style={{ flex: 1, minHeight: 0, flexDirection: 'row' }}>
                    {renderListPane()}
                    {renderPreviewPane()}
                  </View>
                </If>

                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 12,
                    paddingHorizontal: 16,
                    paddingVertical: 12,
                    borderTopWidth: lineWidth(),
                    borderTopColor: C.lineSoft,
                  }}
                >
                  <Button
                    testID="import-workspace-button"
                    surface="subtle"
                    disabled={importing()}
                    accessibilityLabel={tr('Target workspace')}
                    tooltip={textTooltip(() => targetWorkspacePath() ?? tr('Choose workspace…'))}
                    onPress={openWorkspaceChooser}
                    style={{
                      ...controlStyle(),
                      minHeight: 32,
                      height: 32,
                      paddingVertical: 0,
                      paddingHorizontal: 12,
                      borderWidth: lineWidth(),
                      borderColor: C.lineSoft,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 6,
                      maxWidth: 340,
                    }}
                  >
                    <Icon name="folder" size={14} color={C.secondary} />
                    <Text style={{ fontSize: fontSizes.small, color: C.muted }}>
                      {tr('Workspace')}
                    </Text>
                    <Text
                      style={{
                        ...singleLineText,
                        flexShrink: 1,
                        fontSize: fontSizes.secondary,
                        color: targetWorkspacePath() ? C.text : C.muted,
                        fontWeight: fontWeights.medium,
                      }}
                    >
                      {targetWorkspacePath()
                        ? pathBasename(targetWorkspacePath()!)
                        : tr('Choose workspace…')}
                    </Text>
                    <Icon name="down" size={12} color={C.muted} />
                  </Button>

                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                    <If
                      when={Boolean(selectedItem()?.entry.importedSessionId)}
                      else={
                        <ActionButton
                          label={importing() ? tr('Importing…') : tr('Import & Open')}
                          tone="primary"
                          disabled={
                            importing() || loadingPreview() || !preview() || !targetWorkspacePath()
                          }
                          onPress={() => void runImportCopy()}
                          style={{ height: 32, paddingHorizontal: 14 }}
                        />
                      }
                    >
                      <ActionButton
                        label={importing() ? tr('Importing…') : tr('Import new copy')}
                        tone="quiet"
                        disabled={
                          importing() || loadingPreview() || !preview() || !targetWorkspacePath()
                        }
                        onPress={() => void runImportCopy()}
                        style={{ height: 32, paddingHorizontal: 10 }}
                      />
                      <ActionButton
                        label={tr('Open imported')}
                        tone="primary"
                        disabled={importing()}
                        onPress={openExistingImported}
                        style={{ height: 32, paddingHorizontal: 14 }}
                      />
                    </If>
                  </View>
                </View>
              </If>
            </If>
          </If>
        </If>
      </ModalDialog>

      <If when={activePicker()}>
        {(choice) => {
          const current = choice();
          const root = activeRoot();
          return (
            <WorkspacePicker
              instance={current.instance}
              purpose={current.kind === 'source' ? 'project' : 'workspace'}
              target={{
                name: root?.name ?? tr('This computer'),
                hostFs: root ? root.hostFs : host.localFolderPicker !== false,
                wslDistro: root ? root.wslDistro : host.wslDistro,
                query: current.kind === 'source' ? importDirQueryForTarget() : queryForTarget(),
              }}
              current={() => pickerOverlay()?.instance === current.instance}
              close={(instance) => {
                if (pickerOverlay()?.instance !== instance) return false;
                pickerOverlay.set(null);
                return true;
              }}
              create={(workspace) => {
                if (workspace.kind !== 'directory') return;
                if (current.kind === 'workspace') {
                  manualWorkspacePath.set(workspace.path);
                  return;
                }
                void addSourceFolder(current.tool, workspace.path);
              }}
            />
          );
        }}
      </If>
    </>
  );
}
