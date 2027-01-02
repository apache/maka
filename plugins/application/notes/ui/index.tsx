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

import type { JSX } from 'nsh';
import {
  storagePluginView,
  type StageSearchContext,
  type StageSearchItem,
  type StageViewProps,
  type StoragePluginViewInput,
  type UiActivation,
  type UiContext,
  type UiHost,
  type UiToolProps,
} from '../../../../packages/plugin-sdk/src/index.js';
import { createHost, HostProvider } from '../../../../products/maka/workbench/app/host';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { NotesStageView, type NotesRouteParams } from './NotesStageView';
import { NotesStorageView } from './NotesStorageView';
import { NotesToolCard, type NotesToolMethod } from './NotesToolCard';
import { canAccessWorkspaceNotes } from './noteFilters.ts';
import {
  createPersonalNotesStore,
  formatNoteUri,
  listWorkspaceMarkdownFiles,
  type WorkspaceMarkdownFile,
} from './store';

export function activate(context: UiContext<UiHost, JSX.Element>): UiActivation<JSX.Element> {
  const host = createHost(context.host);
  const store = createPersonalNotesStore(host);
  let retry: ReturnType<typeof store.refresh> | undefined;
  // Derive Stage target dynamically from the active deployment instance path (never hardcode).
  const stageTarget = { path: [...context.instance], id: 'notes' };

  return {
    exports: {
      notes: {
        kind: 'stage',
        render(stageProps: StageViewProps<unknown, JSX.Element>) {
          return (
            <HostProvider value={host}>
              <NotesStageView
                stageProps={stageProps as StageViewProps<NotesRouteParams, JSX.Element>}
                host={host}
                store={store}
              />
            </HostProvider>
          );
        },
        async search(query: string, ctx: StageSearchContext): Promise<readonly StageSearchItem[]> {
          await store.ready;
          if (store.listError() !== null) {
            retry ??= store.refresh().finally(() => {
              retry = undefined;
            });
            await retry;
          }
          const items: StageSearchItem[] = store.searchPersonal(query, 6).map((note) => ({
            id: `note:${note.id}`,
            title: note.title,
            detail: tr('Personal note'),
            icon: 'note',
            route: {
              target: stageTarget,
              tabKey: formatNoteUri(note.id),
              params: { uri: formatNoteUri(note.id) },
            },
          }));
          if (canAccessWorkspaceNotes(ctx.sessionId, ctx.workspaceAvailable)) {
            let wsFiles: WorkspaceMarkdownFile[];
            try {
              wsFiles = await listWorkspaceMarkdownFiles(host, ctx.sessionId, query);
            } catch (error) {
              if (items.length > 0) return items;
              throw error;
            }
            for (const file of wsFiles.slice(0, 6)) {
              items.push({
                id: `ws-md:${file.label}`,
                title: file.title,
                detail: file.label,
                icon: 'markdown',
                route: {
                  target: stageTarget,
                  tabKey: `file-stage:${ctx.sessionId}:${file.label}`,
                  params: {
                    kind: 'file',
                    fileTarget: {
                      sessionId: ctx.sessionId,
                      path: file.path,
                      parent: null,
                      title: file.label,
                    },
                  },
                },
              });
            }
          }
          return items;
        },
      },
      'open-notes': {
        kind: 'command',
        run() {
          context.openStage('notes');
        },
      },
      storage: {
        kind: 'view',
        contract: storagePluginView.id,
        render(props) {
          return (
            <HostProvider value={host}>
              <NotesStorageView store={store} input={props.input as StoragePluginViewInput} />
            </HostProvider>
          );
        },
      },
      ...Object.fromEntries(
        (
          [
            ['note-list', 'list'],
            ['note-search', 'search'],
            ['note-read', 'read'],
            ['note-write', 'write'],
            ['note-patch', 'applyPatch'],
          ] as const
        ).map(([id, method]: readonly [string, NotesToolMethod]) => [
          id,
          {
            kind: 'tool_renderer' as const,
            render: (props: UiToolProps) => (
              <NotesToolCard
                {...props}
                method={method}
                openNote={(uri, sessionId) => {
                  context.openStage('notes', {
                    tabKey: uri,
                    params: { uri },
                    sessionId,
                  });
                }}
              />
            ),
          },
        ]),
      ),
    },
  };
}
