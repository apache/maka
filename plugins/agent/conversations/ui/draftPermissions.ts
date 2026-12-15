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
  AgentCreate,
  AgentSession,
  AgentWorkspaceAccess,
  HostCapabilities,
} from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import type { RoleSummary } from '../../../../products/maka/workbench/app/roleSettingsState';

export function clipAccessByRole(
  access: AgentWorkspaceAccess | null,
  role: RoleSummary | null,
): AgentWorkspaceAccess | null {
  if (!role || role.permissions === 'inherit') return access;
  if (role.permissions === 'read_only') return 'read_only';
  return access === 'danger_full_access' ? 'workspace_write' : access;
}

export function draftHostPermissions(
  access: AgentWorkspaceAccess | null,
  role: RoleSummary | null,
  selected: HostCapabilities,
) {
  const hostCapabilityCeiling =
    clipAccessByRole(access, role) === 'read_only'
      ? { desktop: false, browser: false }
      : (role?.hostCapabilityCeiling ?? null);
  return {
    hostCapabilityCeiling,
    hostCapabilities: {
      desktop: selected.desktop === true && hostCapabilityCeiling?.desktop !== false,
      browser: selected.browser === true && hostCapabilityCeiling?.browser !== false,
    },
  };
}

export function draftCreation(
  title: string,
  workspace: AgentCreate['workspace'],
  role: RoleSummary | null,
  backend: AgentCreate['backend'],
  hostCapabilities: Required<HostCapabilities>,
): AgentCreate {
  return {
    title,
    automaticTitle: true,
    labels: [],
    workspace:
      role?.workspace === 'worktree' &&
      (workspace.kind === 'directory' || workspace.kind === 'project')
        ? { kind: 'isolated_git', path: workspace.path }
        : workspace,
    backend,
    hostCapabilities,
    ...(role ? { role: role.slug, roleLocation: role.location } : {}),
  };
}

export function draftPermissionChange(
  session: AgentSession,
  access: AgentWorkspaceAccess | null,
  requests: boolean | null,
  hostCapabilities: Required<HostCapabilities>,
) {
  const settings = {
    access: access ?? session.permissions.access,
    requestPermissions: requests ?? session.permissions.requestPermissions,
  };
  const sandboxChanged =
    settings.access !== session.permissions.access ||
    settings.requestPermissions !== session.permissions.requestPermissions;
  const hostChanged =
    hostCapabilities.desktop !== (session.hostCapabilities?.desktop ?? false) ||
    hostCapabilities.browser !== (session.hostCapabilities?.browser ?? false);
  if (!sandboxChanged && !hostChanged) return null;
  return {
    sessionId: session.id,
    expectedRevision: session.revision,
    title: session.title,
    labels: session.labels,
    ...(sandboxChanged ? { permissions: { settings, revokeGrants: false } } : {}),
    ...(hostChanged ? { hostCapabilities } : {}),
  };
}
