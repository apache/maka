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

export interface PullRequestRepoRef {
  readonly host: string;
  readonly owner: string;
  readonly repo: string;
}

export interface PullRequestIdentityTarget {
  readonly repo?: PullRequestRepoRef;
  readonly number: number;
}

export function pullRequestIdentity(target: PullRequestIdentityTarget): string {
  const repoKey = target.repo
    ? `${target.repo.host.toLowerCase()}/${target.repo.owner}/${target.repo.repo}`
    : 'default';
  return `pr:${repoKey}#${target.number}`;
}

export type StageNavStepLike<
  FileTarget extends {
    readonly sessionId: string;
    readonly path: unknown;
    readonly anchor?: { readonly line?: number };
  } = {
    readonly sessionId: string;
    readonly path: unknown;
    readonly anchor?: { readonly line?: number };
  },
  DiffTarget extends {
    readonly area?: string;
    readonly path: { readonly bytesBase64: string };
  } = {
    readonly area?: string;
    readonly path: { readonly bytesBase64: string };
  },
  PrTarget extends PullRequestIdentityTarget & {
    readonly sessionId: string;
  } = PullRequestIdentityTarget & {
    readonly sessionId: string;
  },
  StageRouteLike extends {
    readonly target: { readonly path: readonly string[]; readonly id: string };
    readonly tabKey?: string;
    readonly params?: unknown;
  } = {
    readonly target: { readonly path: readonly string[]; readonly id: string };
    readonly tabKey?: string;
    readonly params?: unknown;
  },
> =
  | { readonly kind: 'section'; readonly section: 'launchpad' | 'files' | 'changes' }
  | { readonly kind: 'file'; readonly target: FileTarget; readonly rawSource?: boolean }
  | { readonly kind: 'diff'; readonly target: DiffTarget }
  | { readonly kind: 'pr'; readonly target: PrTarget }
  | { readonly kind: 'stage'; readonly route: StageRouteLike };

export function areNavStepsEqual<T extends StageNavStepLike>(
  last: T,
  step: T,
  filePathKey: (path: any) => string,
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
      last.target.anchor?.line === step.target.anchor?.line
    );
  }
  if (last.kind === 'diff' && step.kind === 'diff') {
    return (
      last.target.area === step.target.area &&
      last.target.path.bytesBase64 === step.target.path.bytesBase64
    );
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

export function appendNavStep<T extends StageNavStepLike>(
  stack: readonly T[],
  index: number,
  step: T,
  filePathKey: (path: any) => string,
  limit = 32,
): { stack: T[]; index: number } | null {
  const truncated = stack.slice(0, Math.max(0, index + 1));
  const last = truncated.at(-1);
  if (last && areNavStepsEqual(last, step, filePathKey)) {
    return null;
  }
  const next = [...truncated, step].slice(-limit);
  return { stack: next, index: next.length - 1 };
}

export type SelectableStageTabLike<FileTarget, DiffTarget> =
  | { readonly kind: 'file'; readonly model: { readonly target: FileTarget } }
  | { readonly kind: 'diff'; readonly model: { readonly target: DiffTarget } }
  | {
      readonly kind: 'pr';
      readonly sessionId: string;
      readonly repo?: PullRequestRepoRef;
      readonly number: number;
      readonly title: string;
    }
  | {
      readonly kind: 'stage';
      readonly contribution: {
        readonly id: string;
        readonly instance: { readonly path: readonly string[] };
      };
      readonly tabKey: string;
      readonly params: () => unknown;
    }
  | { readonly kind: 'image' | 'media' };

export function navStepForSelectedTab<
  FileTarget extends {
    readonly sessionId: string;
    readonly path: unknown;
    readonly anchor?: { readonly line?: number };
  },
  DiffTarget extends {
    readonly area?: string;
    readonly path: { readonly bytesBase64: string };
  },
>(
  chosen: SelectableStageTabLike<FileTarget, DiffTarget> | undefined,
  readParams: (read: () => unknown) => unknown = (read) => read(),
):
  | { kind: 'file'; target: FileTarget }
  | { kind: 'diff'; target: DiffTarget }
  | {
      kind: 'pr';
      target: {
        sessionId: string;
        repo?: PullRequestRepoRef;
        number: number;
        title: string;
      };
    }
  | {
      kind: 'stage';
      route: {
        target: { path: string[]; id: string };
        tabKey: string;
        params: unknown;
      };
    }
  | null {
  if (!chosen) return null;
  if (chosen.kind === 'file') {
    return { kind: 'file', target: chosen.model.target };
  }
  if (chosen.kind === 'diff') {
    return { kind: 'diff', target: chosen.model.target };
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
