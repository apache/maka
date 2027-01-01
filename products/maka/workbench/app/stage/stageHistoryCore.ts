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
  StageRoute,
  UiContributionRef,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { WorkspacePullRequestTarget } from '../../../../../packages/plugin-sdk/src/workspace-view.js';
import type { CurrentDiffTarget } from '../currentDiffState';
import type { WorkspaceFileTarget } from '../workspaceFileState';

export type StageNavStep =
  | { readonly kind: 'section'; readonly section: 'launchpad' | 'files' | 'changes' }
  | { readonly kind: 'file'; readonly target: WorkspaceFileTarget; readonly rawSource?: boolean }
  | { readonly kind: 'diff'; readonly target: CurrentDiffTarget; readonly identity: string }
  | { readonly kind: 'pr'; readonly target: WorkspacePullRequestTarget }
  | { readonly kind: 'stage'; readonly route: StageRoute };

export type SelectableStageTab =
  | { readonly kind: 'file'; readonly model: { readonly target: WorkspaceFileTarget } }
  | {
      readonly kind: 'diff';
      readonly model: { readonly target: CurrentDiffTarget };
      readonly identity: string;
    }
  | {
      readonly kind: 'pr';
      readonly sessionId: string;
      readonly repo?: WorkspacePullRequestTarget['repo'];
      readonly number: number;
      readonly title: string;
    }
  | {
      readonly kind: 'stage';
      readonly contribution: Pick<UiContributionRef, 'id' | 'instance'>;
      readonly tabKey: string;
      readonly params: () => unknown;
    }
  | { readonly kind: 'image' | 'media' };

export function pullRequestIdentity(
  target: Pick<WorkspacePullRequestTarget, 'repo' | 'number'>,
): string {
  const repoKey = target.repo
    ? `${target.repo.host.toLowerCase()}/${target.repo.owner}/${target.repo.repo}`
    : 'default';
  return `pr:${repoKey}#${target.number}`;
}

export function areNavStepsEqual(
  last: StageNavStep,
  step: StageNavStep,
  filePathKey: (path: WorkspaceFileTarget['path']) => string,
): boolean {
  if (last.kind !== step.kind) return false;
  if (last.kind === 'section' && step.kind === 'section') {
    return last.section === step.section;
  }
  if (last.kind === 'pr' && step.kind === 'pr') {
    return (
      last.target.sessionId === step.target.sessionId &&
      pullRequestIdentity(last.target) === pullRequestIdentity(step.target)
    );
  }
  if (last.kind === 'file' && step.kind === 'file') {
    return (
      last.target.sessionId === step.target.sessionId &&
      filePathKey(last.target.path) === filePathKey(step.target.path) &&
      last.target.anchor?.line === step.target.anchor?.line &&
      Boolean(last.rawSource) === Boolean(step.rawSource)
    );
  }
  if (last.kind === 'diff' && step.kind === 'diff') {
    return last.identity === step.identity;
  }
  if (last.kind === 'stage' && step.kind === 'stage') {
    return (
      last.route.tabKey === step.route.tabKey &&
      last.route.target.id === step.route.target.id &&
      last.route.target.path.length === step.route.target.path.length &&
      last.route.target.path.every((seg, idx) => seg === step.route.target.path[idx])
    );
  }
  return false;
}

export function appendNavStep(
  stack: readonly StageNavStep[],
  index: number,
  step: StageNavStep,
  filePathKey: (path: WorkspaceFileTarget['path']) => string,
  limit = 32,
): { stack: StageNavStep[]; index: number } | null {
  const truncated = stack.slice(0, Math.max(0, index + 1));
  const last = truncated.at(-1);
  if (last && areNavStepsEqual(last, step, filePathKey)) {
    return null;
  }
  const next = [...truncated, step].slice(-limit);
  return { stack: next, index: next.length - 1 };
}

export function navStepForSelectedTab(
  chosen: SelectableStageTab | undefined,
  readParams: (read: () => unknown) => unknown = (read) => read(),
): StageNavStep | null {
  if (!chosen) return null;
  if (chosen.kind === 'file') {
    // Every `kind: 'file'` tab is opened via `openFileRaw`, so re-selecting it
    // preserves `rawSource: true` and Back/Forward will not re-dispatch to a plugin stage.
    return { kind: 'file', target: chosen.model.target, rawSource: true };
  }
  if (chosen.kind === 'diff') {
    return { kind: 'diff', target: chosen.model.target, identity: chosen.identity };
  }
  if (chosen.kind === 'pr') {
    return {
      kind: 'pr',
      target: {
        sessionId: chosen.sessionId,
        ...(chosen.repo ? { repo: chosen.repo } : {}),
        number: chosen.number,
        title: chosen.title,
      },
    };
  }
  if (chosen.kind === 'stage') {
    return {
      kind: 'stage',
      route: {
        target: {
          path: [...chosen.contribution.instance.path],
          id: chosen.contribution.id,
        },
        tabKey: chosen.tabKey,
        params: readParams(chosen.params),
      },
    };
  }
  return null;
}
