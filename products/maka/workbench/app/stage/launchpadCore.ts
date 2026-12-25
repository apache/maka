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

export const WORKSPACE_FILES_PACKAGE_ID = 'maka.agent.workspace-files';

export interface LaunchpadStageContributionLike {
  readonly id?: string;
  readonly declaration: {
    readonly kind: string;
    readonly launchpad?: boolean;
    readonly order?: number | null;
  };
  readonly instance: {
    readonly package?: {
      readonly id?: string;
    };
  };
}

export function isLaunchpadWorkspaceAllowed(
  sessionId: string | null,
  hideWorkspaceTools?: boolean,
): boolean {
  return sessionId !== null && !hideWorkspaceTools;
}

export function filterLaunchpadStages<T extends LaunchpadStageContributionLike>(
  stages: readonly T[],
  workspaceAllowed: boolean,
  options?: { readonly allowInteractiveTerminal?: boolean },
): T[] {
  const allowInteractiveTerminal = options?.allowInteractiveTerminal ?? true;
  return stages
    .filter(
      (item) =>
        item.declaration.kind === 'stage' &&
        item.declaration.launchpad &&
        (workspaceAllowed || item.instance.package?.id !== WORKSPACE_FILES_PACKAGE_ID) &&
        (allowInteractiveTerminal ||
          item.instance.package?.id !== WORKSPACE_FILES_PACKAGE_ID ||
          item.id !== 'terminals'),
    )
    .slice()
    .sort((a, b) => {
      const ao = a.declaration.kind === 'stage' ? (a.declaration.order ?? 100) : 100;
      const bo = b.declaration.kind === 'stage' ? (b.declaration.order ?? 100) : 100;
      return ao - bo;
    });
}

export function isWorkspaceStageContribution(
  contribution: Pick<LaunchpadStageContributionLike, 'instance'>,
): boolean {
  return contribution.instance.package?.id === WORKSPACE_FILES_PACKAGE_ID;
}

export function canOpenWorkspaceResource(
  sessionId: string | null,
  hideWorkspaceTools?: (sessionId: string) => boolean,
): boolean {
  return sessionId !== null && !(hideWorkspaceTools?.(sessionId) ?? false);
}

export function shouldDispatchFileToExtensionStage(
  hasAnchor: boolean,
  displaySession: string | null,
  hideWorkspaceTools?: (sessionId: string) => boolean,
): boolean {
  return !hasAnchor && canOpenWorkspaceResource(displaySession, hideWorkspaceTools);
}

export function canShowWorkspaceChangesCommand(
  sessionId: string | null,
  sessions: readonly string[],
  hideWorkspaceTools?: (sessionId: string) => boolean,
): boolean {
  return (
    sessionId !== null &&
    sessions.includes(sessionId) &&
    canOpenWorkspaceResource(sessionId, hideWorkspaceTools)
  );
}

export function parseStageUriTarget(raw: string): { uri: string; scheme: string } | null {
  const trimmed = raw.trim();
  const match = /^([a-zA-Z][a-zA-Z0-9+.-]*):(.*)$/s.exec(trimmed);
  if (!match) return null;
  const scheme = match[1].toLowerCase();
  return { uri: `${scheme}:${match[2]}`, scheme };
}
