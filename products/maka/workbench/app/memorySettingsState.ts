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

import { signal } from 'nsh';
import type { Host, Input, Output } from './host';
import type {
  AgentProject,
  AgentProjectCursor,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import { tr } from './locale';
import { createSettingsDiscard } from './settingsDiscard';
import { settingsRejection, type SettingsOperations } from './settingsOperations';
import { createText, errorMessage, errorText, message, UiError } from './text';

type Section = 'always' | 'automatic';
type Scope = Exclude<Input<'agent', 'memorySection'>['scope'], { kind: 'project' }>;
type Change = Input<'agent', 'changeMemory'>;
type Result = Output<'agent', 'changeMemory'>;
type Page = Output<'agent', 'memorySection'>;
type RecordData = Page['records'][number];
type Preferences = Output<'settings', 'assistantPreferences'>;
type Draft = {
  section: Section;
  scope: Scope;
  original: RecordData | null;
  body: string;
  latest?: RecordData | null;
};
type Project = Pick<AgentProject, 'reference' | 'path' | 'name' | 'available'>;
const pageSize = 6;

function memoryConflict() {
  return new UiError(
    'This conflicts with an existing memory. Edit that memory or revise this text.',
  );
}

async function projectsForMemory(host: Host) {
  const projects: Project[] = [];
  let cursor: AgentProjectCursor | null = null;
  do {
    const page: Output<'agent', 'projects'> = await host.query('agent', 'projects', {
      kind: 'list',
      cursor,
    } satisfies Input<'agent', 'projects'>);
    if (page.kind === 'changed')
      throw new UiError('Projects changed while reading. Refresh to try again.');
    if (page.kind !== 'projects') throw new UiError('Projects are unavailable.');
    projects.push(...page.projects.filter((project) => !project.archived));
    cursor = page.next;
  } while (cursor);
  return projects;
}

async function resolutionContext(host: Host): Promise<Change['resolution']> {
  const models = await host.query('settings', 'models', { kind: 'start' });
  if (models.kind !== 'ready' || models.defaultModel.kind !== 'ready') return null;
  return { model: models.defaultModel.choice.selection };
}

export function createMemorySettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
) {
  const preferences = signal<Pick<Preferences, 'revision' | 'memory'> | null>(null);
  const projects = signal<Project[]>([]);
  const loading = signal(false);
  const projectsError = createText();
  const draft = signal<Draft | null>(null);
  const deleting = signal<{
    section: Section;
    scope: Scope;
    id: RecordData['id'];
    revision: RecordData['revision'];
  } | null>(null);
  const discard = createSettingsDiscard(() => {
    const edit = draft();
    return !!edit && edit.body !== (edit.original?.body ?? '');
  }, cancel);
  const enabled = () => !!(preferences()?.memory.enabled && preferences()?.memory.agentReadEnabled);
  const busy = () =>
    operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;
  const choices = () => [
    { value: '', title: tr('Global') },
    ...projects().map((project) => ({
      value: project.reference.id,
      title: project.name,
      detail: project.path ?? undefined,
      disabled: !project.available || !project.path,
    })),
  ];
  let generation = 0;
  function cancel() {
    const edit = draft();
    draft.set(null);
    if (edit) {
      const group = edit.section === 'always' ? always : automatic;
      if (group.resetMissingProject()) void group.load();
    }
  }
  const leave = (next: () => void) =>
    discard.leave(() => {
      cancel();
      next();
    });

  function section(kind: Section) {
    const expanded = signal(false);
    const projectId = signal('');
    const cursors = signal<string[]>([]);
    const page = signal<Page | null>(null);
    const fetching = signal(false);
    const problem = createText();
    const selected = signal<RecordData | null>(null);
    const evidence = signal<Output<'agent', 'memoryEvidence'> | null>(null);
    const versions = signal<Output<'agent', 'memoryHistory'> | null>(null);
    const detailError = createText();
    const loadingDetail = signal(false);
    const editing = () => (draft()?.section === kind ? draft() : null);
    let request = 0;
    let detailRequest = 0;

    function scope(): Scope {
      if (!projectId()) return { kind: 'personal' };
      const project = projects().find((item) => item.reference.id === projectId());
      if (!project?.available || !project.path) throw new UiError('Projects are unavailable.');
      return {
        kind: 'registered_project',
        projectId: project.reference.id,
        path: project.path,
      };
    }
    function clearDetail() {
      detailRequest++;
      loadingDetail.set(false);
      selected.set(null);
      evidence.set(null);
      versions.set(null);
      detailError.set('');
    }
    function close() {
      request++;
      expanded.set(false);
      fetching.set(false);
      page.set(null);
      cursors.set([]);
      clearDetail();
    }

    function resetMissingProject() {
      if (
        !projectId() ||
        projectsError() ||
        editing() ||
        projects().some((item) => item.reference.id === projectId())
      )
        return false;
      if (deleting()?.section === kind) deleting.set(null);
      projectId.set('');
      cursors.set([]);
      page.set(null);
      clearDetail();
      return true;
    }
    async function load(stack = cursors()): Promise<void> {
      if (!expanded() || !active()) return;
      const current = ++request;
      fetching.set(true);
      problem.set('');
      try {
        const result = await host.query('agent', 'memorySection', {
          scope: scope(),
          section: kind,
          limit: pageSize,
          after: stack.at(-1),
        });
        if (request !== current) return;
        if (stack.length && !result.records.length) return await load(stack.slice(0, -1));
        cursors.set(stack);
        page.set(result);
        const previous = selected();
        if (previous) {
          const latest = result.records.find((row) => row.id === previous.id);
          if (!latest) clearDetail();
          else if (latest.revision !== previous.revision) void select(latest);
        }
      } catch (reason) {
        if (current === request) {
          page.set(null);
          clearDetail();
          problem.set(errorText(reason, 'Could not load memories.'));
        }
      } finally {
        if (current === request) fetching.set(false);
      }
    }

    async function readDetail(item: RecordData, data: 'source' | 'history', after?: number | null) {
      const current = ++detailRequest;
      loadingDetail.set(true);
      detailError.set('');
      try {
        const input = { scope: scope(), id: item.id };
        if (data === 'history') {
          const result = await host.query('agent', 'memoryHistory', {
            ...input,
            after,
            limit: 5,
          });
          if (current === detailRequest)
            versions.set(
              after == null
                ? result
                : {
                    ...result,
                    versions: [...(versions()?.versions ?? []), ...result.versions],
                  },
            );
        } else {
          const sources = await host.query('agent', 'memoryEvidence', {
            ...input,
            assertion: item.assertion,
            after,
            limit: 3,
          });
          if (current !== detailRequest) return;
          evidence.set(
            after == null
              ? sources
              : {
                  ...sources,
                  evidence: [...(evidence()?.evidence ?? []), ...sources.evidence],
                },
          );
        }
      } catch (reason) {
        if (current === detailRequest)
          detailError.set(
            errorText(
              reason,
              data === 'history'
                ? 'Could not load memory history.'
                : 'Could not load memory sources.',
            ),
          );
      } finally {
        if (current === detailRequest) loadingDetail.set(false);
      }
    }
    function select(item: RecordData) {
      clearDetail();
      selected.set(item);
      void readDetail(item, 'source');
    }
    function beginEdit(original: RecordData | null) {
      if (!original) clearDetail();
      draft.set({
        section: kind,
        scope: scope(),
        original,
        body: original?.body ?? '',
      });
    }

    async function finish(result: Result, success: Parameters<typeof message>[0], target: Scope) {
      switch (result.kind) {
        case 'conflict': {
          const edit = editing();
          if (edit?.original) {
            const latest = await host.query('agent', 'memory', {
              scope: target,
              id: edit.original.id,
            });
            draft.set({ ...edit, latest });
            await load();
            return;
          }
          clearDetail();
          await load();
          throw new UiError(
            'This memory changed elsewhere. Review the latest version before saving.',
          );
        }
        case 'invalid_state':
        case 'not_found':
          clearDetail();
          await load();
          throw new UiError('This memory is no longer available.');
        case 'suppressed':
          throw new UiError('This matches a previously deleted memory.');
        case 'retryable':
          if (result.reason.includes('requires resolution.'))
            throw new UiError(
              'Could not verify duplicate memories. Choose a default model and try again.',
            );
          throw new Error(result.reason);
        case 'skipped_conflict':
          throw memoryConflict();
      }
      operations.notice.set(message(success));
      draft.set(null);
      clearDetail();
      await Promise.all([always.load(), automatic.load()]);
    }
    function change(edit: Change['edit'], success: Parameters<typeof message>[0], target?: Scope) {
      return operations.run(async () => {
        const current = scope();
        if (
          target &&
          (target.kind !== current.kind ||
            (target.kind === 'registered_project' && target.projectId !== projectId()))
        )
          throw new UiError('Projects are unavailable.');
        const input: Change = { scope: current, edit };
        try {
          let result = await operations.mutate('agent', 'changeMemory', input);
          if (result.kind === 'retryable' && result.reason.includes('requires resolution.')) {
            if (!enabled())
              throw new UiError('Enable memory to check for duplicates with the default model.');
            const resolution = await resolutionContext(host);
            if (resolution)
              result = await operations.mutate('agent', 'changeMemory', {
                ...input,
                resolution,
              });
          }
          await finish(result, success, current);
        } catch (reason) {
          if (errorMessage(reason)?.includes('pinned memory exceeds'))
            throw new UiError('Shorten this memory or unpin another one to free up space.');
          throw reason;
        }
      });
    }
    return {
      kind,
      expanded,
      projectId,
      page,
      fetching,
      problem,
      selected,
      evidence,
      versions,
      loadingDetail,
      detailError,
      editing,
      close,
      resetMissingProject,
      load,
      pageNumber: () => cursors().length + 1,
      toggle: () =>
        leave(() => {
          if (expanded()) close();
          else {
            expanded.set(true);
            void load([]);
          }
        }),
      chooseProject: (id: string) =>
        leave(() => {
          clearDetail();
          page.set(null);
          cursors.set([]);
          projectId.set(id);
          void load([]);
        }),
      step: (forward: boolean) =>
        leave(() => {
          clearDetail();
          const cursor = page()?.next;
          void load(forward && cursor ? [...cursors(), cursor] : cursors().slice(0, -1));
        }),
      choose: (item: RecordData) => leave(() => select(item)),
      add: () => leave(() => beginEdit(null)),
      edit: () => leave(() => beginEdit(selected())),
      save: () => {
        const edit = editing();
        if (!edit || !edit.body.trim() || 'latest' in edit) return;
        const body = edit.body.trim();
        return change(
          edit.original
            ? {
                kind: 'correct',
                id: edit.original.id,
                expectedRevision: edit.original.revision,
                body,
                metadata: edit.original.metadata,
              }
            : { kind: kind === 'always' ? 'create_always' : 'create', body },
          'Memory saved.',
          edit.scope,
        );
      },
      togglePin: () => {
        const item = selected();
        if (item)
          return change(
            {
              kind: 'set_always',
              id: item.id,
              expectedRevision: item.revision,
              always: kind !== 'always',
            },
            kind === 'always' ? 'Memory unpinned.' : 'Memory pinned.',
          );
      },
      requestDelete: () => {
        const item = selected();
        if (item)
          deleting.set({
            section: kind,
            scope: scope(),
            id: item.id,
            revision: item.revision,
          });
      },
      remove: () => {
        const item = deleting();
        if (item?.section !== kind) return;
        deleting.set(null);
        return change(
          { kind: 'delete', id: item.id, expectedRevision: item.revision },
          'Memory deleted.',
          item.scope,
        );
      },
      history: () => {
        const item = selected();
        if (item) void readDetail(item, 'history', versions()?.next);
      },
      moreEvidence: () => {
        const item = selected();
        if (item) void readDetail(item, 'source', evidence()?.next);
      },
      retryDetail: () => {
        const item = selected();
        if (item) select(item);
      },
    };
  }

  const always = section('always');
  const automatic = section('automatic');
  function closeAll() {
    always.close();
    automatic.close();
    deleting.set(null);
  }
  async function refresh() {
    if (!active()) return;
    const current = ++generation;
    loading.set(true);
    try {
      const next = await host.query('settings', 'assistantPreferences', {});
      if (current !== generation) return;
      preferences.set(next);
      projectsError.set('');
      try {
        const items = await projectsForMemory(host);
        if (current !== generation) return;
        projects.set(items);
        always.resetMissingProject();
        automatic.resetMissingProject();
      } catch (reason) {
        if (current !== generation) return;
        projectsError.set(errorText(reason, 'Projects are unavailable.'));
      }
      await Promise.all([always.load(), automatic.load()]);
    } catch (reason) {
      if (current === generation) operations.report(reason);
    } finally {
      if (current === generation) loading.set(false);
    }
  }
  function toggle() {
    const before = preferences();
    if (!before || busy() || loading()) return;
    const on = !enabled();
    void operations.run(async () => {
      const result: Output<'settings', 'updateAssistantPreferences'> = await operations.mutate(
        'settings',
        'updateAssistantPreferences',
        {
          expectedRevision: before.revision,
          mutation: {
            kind: 'memory',
            value: { enabled: on, agentReadEnabled: on },
          },
        },
      );
      if (result.kind === 'committed') {
        preferences.set({
          revision: result.revision,
          memory: { enabled: on, agentReadEnabled: on },
        });
        return;
      }
      if (result.kind === 'revision_conflict') await refresh();
      throw settingsRejection(result);
    });
  }
  return {
    always,
    automatic,
    enabled,
    busy,
    loading,
    choices,
    projectsError,
    toggle,
    draft,
    deleting,
    discard,
    loaded: () => preferences() !== null,
    changeBody: (body: string) => {
      const edit = draft();
      if (edit) draft.set({ ...edit, body });
    },
    review: () => {
      const edit = draft();
      if (!edit?.latest) return;
      draft.set({
        section: edit.section,
        scope: edit.scope,
        original: edit.latest,
        body: edit.body,
      });
    },
    cancel,
    activate: () => void refresh(),
    refresh,
    deactivate: () => {
      generation++;
      closeAll();
      projects.set([]);
      preferences.set(null);
      draft.set(null);
      discard.clear();
    },
    navigation: () =>
      JSON.stringify([always.expanded(), automatic.expanded(), draft()?.section, discard.asking()]),
    back: () => {
      if (busy()) return false;
      if (deleting()) {
        deleting.set(null);
        return false;
      }
      if (discard.back()) return false;
      if (draft()) {
        cancel();
        return false;
      }
      return true;
    },
    leave,
    async recovered(value: unknown) {
      if (!active()) return;
      if (value && typeof value === 'object' && 'kind' in value) {
        if (value.kind === 'skipped_conflict') throw memoryConflict();
        if (value.kind === 'saved' || value.kind === 'evidence_added') draft.set(null);
      }
      await refresh();
    },
  };
}

export type MemorySettingsOwner = ReturnType<typeof createMemorySettings>;
export type MemoryGroup = MemorySettingsOwner['always'];
