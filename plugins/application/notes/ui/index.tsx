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
import type {
  StageSearchContext,
  StageSearchItem,
  StageViewProps,
  UiActivation,
  UiCommandContext,
  UiContext,
  UiHost,
} from '../../../../packages/plugin-sdk/src/index.js';
import { createHost, HostProvider } from '../../../../products/maka/workbench/app/host';
import { parentPathOf } from '../../../../products/maka/workbench/app/reviewState';
import { NotesStageView, type NotesStageParams } from './NotesStageView';
import { createPersonalNotesStore, listWorkspaceMarkdownFiles } from './store';

export function activate(context: UiContext<UiHost, JSX.Element>): UiActivation<JSX.Element> {
  const host = createHost(context.application);
  const store = createPersonalNotesStore();
  const stageTarget = { path: ['notes-ui'], id: 'notes' };

  return {
    exports: {
      notes: {
        kind: 'stage',
        render(stageProps: StageViewProps<unknown, JSX.Element>) {
          return (
            <HostProvider value={host}>
              <NotesStageView
                host={host}
                store={store}
                stageProps={stageProps as StageViewProps<NotesStageParams, JSX.Element>}
              />
            </HostProvider>
          );
        },
        async search(query: string, ctx: StageSearchContext): Promise<readonly StageSearchItem[]> {
          await store.ready;
          const personalHits: StageSearchItem[] = store
            .searchPersonal(query)
            .slice(0, 5)
            .map((note) => ({
              id: `personal:${note.id}`,
              title: note.title,
              detail: 'Notes',
              icon: 'note',
              route: {
                target: stageTarget,
                tabKey: `note://${note.id}`,
                params: { kind: 'personal', noteId: note.id },
              },
            }));

          const workspaceHits: StageSearchItem[] = ctx.sessionId
            ? (await listWorkspaceMarkdownFiles(host, ctx.sessionId, query))
                .slice(0, 5)
                .map((file) => ({
                  id: `ws-md:${file.label}`,
                  title: file.label,
                  detail: 'Markdown',
                  icon: 'markdown',
                  route: {
                    target: stageTarget,
                    tabKey: `md:${ctx.sessionId}:${file.label}`,
                    params: {
                      kind: 'workspace-markdown',
                      fileTarget: {
                        sessionId: ctx.sessionId!,
                        path: file.path,
                        parent: parentPathOf(file.path),
                        title: file.label,
                      },
                    },
                  },
                }))
            : [];

          return [...personalHits, ...workspaceHits];
        },
      },
      'open-notes': {
        kind: 'command',
        run(cmdCtx: UiCommandContext) {
          context.openStage('notes', {
            tabKey: 'notes',
            sessionId: cmdCtx.sessionId,
          });
        },
      },
    },
  };
}
