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

import type { InteractionAnswer, InteractionRequest } from '@sdk/runtime';

export type TranslateFn = (key: string, params?: Record<string, string | number>) => string;

const REJECTION_MESSAGES: Record<string, string> = {
  not_your_child: 'This conversation is not managed by the caller.',
  human_action_required: 'User action is required.',
  authorization_changed: 'Permissions have changed.',
  permission_requests_disabled: 'Permission requests are disabled.',
  closed: 'Request is already closed.',
  unavailable: 'Request is unavailable.',
  invalid_answer: 'Answer is invalid.',
  unsupported: 'Answer is unsupported.',
};

export function formatInteractionRejection(reason: string, tr: TranslateFn): string {
  return tr(REJECTION_MESSAGES[reason] ?? 'Request rejected ({reason}).', { reason });
}

function exactObject(value: unknown, keys: string[]): Record<string, unknown> | null {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return null;
  const obj = value as Record<string, unknown>;
  return Object.keys(obj).length === keys.length && keys.every((k) => Object.hasOwn(obj, k))
    ? obj
    : null;
}

/**
 * Formats every filesystem and network rule in a permission grant.
 * Returns null if the shape contains unrecognized fields so unknown grants can
 * never be approved blindly from the Web UI.
 */
export function describePermissions(value: unknown, tr: TranslateFn): string[] | null {
  const grants = exactObject(value, ['filesystem', 'network']);
  if (!grants || !Array.isArray(grants.filesystem)) return null;

  const lines: string[] = [];
  for (const item of grants.filesystem) {
    const rule = exactObject(item, ['path', 'scope', 'access']);
    if (
      !rule ||
      typeof rule.path !== 'string' ||
      !rule.path ||
      (rule.scope !== 'exact' && rule.scope !== 'subtree') ||
      (rule.access !== 'read' && rule.access !== 'write')
    ) {
      return null;
    }
    lines.push(
      tr('{access} · {scope}: {path}', {
        access: rule.access === 'write' ? tr('Read/write') : tr('Read only'),
        scope: rule.scope === 'subtree' ? tr('path and descendants') : tr('exact path'),
        path: rule.path,
      }),
    );
  }
  if (lines.length === 0) {
    lines.push(tr('Filesystem: no additional access'));
  }

  if (grants.network === 'allowed') {
    lines.push(tr('Network: all destinations'));
  } else if (grants.network === 'denied') {
    lines.push(tr('Network: no access'));
  } else {
    const network = exactObject(grants.network, ['restricted']);
    const restricted = exactObject(network?.restricted, ['destinations']);
    if (!restricted || !Array.isArray(restricted.destinations)) return null;
    if (restricted.destinations.length === 0) {
      lines.push(tr('Network: no destinations'));
    }
    for (const dest of restricted.destinations) {
      const target = exactObject(dest, ['host', 'port']);
      if (
        !target ||
        typeof target.host !== 'string' ||
        !target.host ||
        typeof target.port !== 'number' ||
        !Number.isInteger(target.port) ||
        target.port < 1 ||
        target.port > 65535
      ) {
        return null;
      }
      lines.push(
        tr('Network: {host}:{port}', {
          host: target.host,
          port: target.port,
        }),
      );
    }
  }
  return lines;
}

function describeGrantScope(scope: unknown, tr: TranslateFn): string | null {
  if (!scope || typeof scope !== 'object') return null;
  const kind = (scope as { kind?: unknown }).kind;
  const fields = (...keys: string[]) => exactObject(scope, ['kind', ...keys]);
  const nonEmpty = (v: unknown): v is string => typeof v === 'string' && v.trim().length > 0;

  switch (kind) {
    case 'browser_origin': {
      const v = fields('origin');
      return nonEmpty(v?.origin) ? v.origin : null;
    }
    case 'browser_profile': {
      const v = fields('browserId', 'generation');
      return nonEmpty(v?.browserId) && nonEmpty(v?.generation)
        ? tr('Browser profile: {browser} · {generation}', {
            browser: v.browserId,
            generation: v.generation,
          })
        : null;
    }
    case 'capability':
      return fields() ? tr('Entire capability') : null;
    case 'mcp_tool': {
      const v = fields('serverId', 'toolName');
      return nonEmpty(v?.serverId) && nonEmpty(v?.toolName)
        ? `MCP: ${v.serverId} / ${v.toolName}`
        : null;
    }
    case 'computer_app': {
      const v = fields('platform', 'applicationId');
      return (v?.platform === 'macos' || v?.platform === 'windows') && nonEmpty(v?.applicationId)
        ? `${v.platform === 'macos' ? 'macOS' : 'Windows'}: ${v.applicationId}`
        : null;
    }
    default:
      return null;
  }
}

function describeChildDecision(value: unknown, tr: TranslateFn): string[] | null {
  const answer = exactObject(value, ['kind', 'decision']);
  if (!answer) return null;
  if (answer.kind === 'permissions') {
    const decision = exactObject(answer.decision, ['decision', 'permissions', 'scope']);
    if (!decision || decision.decision !== 'allow') return null;
    if (
      decision.scope !== 'once' &&
      decision.scope !== 'run' &&
      decision.scope !== 'session' &&
      decision.scope !== 'always'
    ) {
      return null;
    }
    const permLines = describePermissions(decision.permissions, tr);
    if (!permLines) return null;
    return [tr('Scope: {scope}', { scope: decision.scope }), ...permLines];
  }
  if (
    answer.kind === 'computer_app' &&
    (answer.decision === 'once' || answer.decision === 'session' || answer.decision === 'always')
  ) {
    return [tr('Computer app access ({scope})', { scope: answer.decision })];
  }
  if (answer.kind === 'client_capability' && answer.decision === 'allow') {
    return [tr('Allow capability access')];
  }
  return null;
}

export interface ApprovalAction {
  label: string;
  answer: InteractionAnswer;
}

export interface ApprovalCardModel {
  title: string;
  command?: string;
  cwd?: string;
  reason?: string;
  detailLines: string[];
  desktopOnly?: boolean;
  primaryAllow?: ApprovalAction;
  secondaryAllow?: ApprovalAction;
  deny?: ApprovalAction;
}

/**
 * Builds the exact rendered details and legal actions for any non-question
 * InteractionRequest. Unknown grant shapes and uninspected service arguments
 * stay deny-only with an explicit Desktop review notice.
 */
export function describeApproval(
  req: Exclude<InteractionRequest, { kind: 'question' }>,
  tr: TranslateFn,
): ApprovalCardModel {
  switch (req.kind) {
    case 'permissions': {
      const permLines = describePermissions(req.request.permissions, tr);
      const command = req.request.command?.command;
      const cwd = req.request.command?.cwd ?? undefined;
      const reason = req.request.reason ?? undefined;
      const deny: ApprovalAction = {
        label: tr('Deny'),
        answer: { kind: 'permissions', decision: { decision: 'deny' } },
      };
      if (!permLines) {
        return {
          title: tr('Permission request'),
          command,
          cwd,
          reason,
          detailLines: [tr('Unrecognized permission grant. Review and approve on Desktop.')],
          desktopOnly: true,
          deny,
        };
      }
      const allowWith = (scope: 'once' | 'session'): InteractionAnswer => ({
        kind: 'permissions',
        decision: {
          decision: 'allow',
          scope,
          permissions: req.request.permissions,
        },
      });
      // Host rejects scope='once' when toolUseId is null (executor-level requests).
      if (req.toolUseId == null) {
        return {
          title: tr('Permission request'),
          command,
          cwd,
          reason,
          detailLines: permLines,
          primaryAllow: { label: tr('Allow for session'), answer: allowWith('session') },
          deny,
        };
      }
      return {
        title: tr('Permission request'),
        command,
        cwd,
        reason,
        detailLines: permLines,
        primaryAllow: { label: tr('Allow once'), answer: allowWith('once') },
        secondaryAllow: { label: tr('Allow for session'), answer: allowWith('session') },
        deny,
      };
    }

    case 'session_approval': {
      // Delegated child request target details are not embedded in session_approval;
      // stay deny-only in Web to prevent blind approval of uninspected child grants.
      const lines = describeChildDecision(req.answer, tr) ?? [];
      return {
        title: tr('Session approval'),
        detailLines: [...lines, tr('Review this delegated approval on Desktop.')],
        desktopOnly: true,
        deny: {
          label: tr('Deny'),
          answer: { kind: 'session_approval', decision: 'deny' },
        },
      };
    }

    case 'service_approval': {
      // Service approval arguments require full inspection on Desktop before allowing.
      return {
        title: tr('Service approval'),
        command: `${req.service}.${req.method} (${req.binding})`,
        detailLines: [tr('Full service arguments are not shown here. Review on Desktop or deny.')],
        desktopOnly: true,
        deny: {
          label: tr('Deny'),
          answer: { kind: 'service_approval', decision: 'deny' },
        },
      };
    }

    case 'computer_app': {
      const detailLines = [
        req.display.appPath,
        req.target?.toolName,
        req.target?.serverId,
        req.display.risk === 'high'
          ? tr('Application risk: high')
          : req.display.risk === 'low'
            ? tr('Application risk: low')
            : tr('Application risk is unknown. Review before allowing.'),
        req.display.warning,
      ].filter((line): line is string => Boolean(line));
      return {
        title: tr('Application access'),
        detailLines,
        primaryAllow: {
          label: tr('Allow once'),
          answer: { kind: 'computer_app', decision: 'once' },
        },
        secondaryAllow: {
          label: tr('Allow for session'),
          answer: { kind: 'computer_app', decision: 'session' },
        },
        deny: {
          label: tr('Deny'),
          answer: { kind: 'computer_app', decision: 'deny' },
        },
      };
    }

    case 'client_capability': {
      const scopeLine = describeGrantScope(req.target?.scope, tr);
      const deny: ApprovalAction = {
        label: tr('Deny'),
        answer: { kind: 'client_capability', decision: 'deny' },
      };
      if (!scopeLine) {
        return {
          title: tr('Capability request'),
          detailLines: [tr('Review this capability request on Desktop.')],
          desktopOnly: true,
          deny,
        };
      }
      const header = [
        req.target?.providerId,
        req.target?.contractId,
        req.target?.serverId,
        req.target?.toolName,
        req.target?.capability,
      ]
        .filter((v): v is string => typeof v === 'string' && v.length > 0)
        .join(' · ');
      return {
        title: tr('Capability request'),
        detailLines: [header, scopeLine].filter(Boolean),
        primaryAllow: {
          label: tr('Allow'),
          answer: { kind: 'client_capability', decision: 'allow' },
        },
        deny,
      };
    }

    case 'form':
      return {
        title: tr('Form input required'),
        detailLines: [req.message, tr('Complete this form on Desktop, or decline here.')].filter(
          Boolean,
        ),
        desktopOnly: true,
        deny: {
          label: tr('Decline'),
          answer: { kind: 'form', action: 'decline' },
        },
      };

    case 'system_permission':
      return {
        title: tr('System permission required'),
        detailLines: [tr('Grant this system permission on Desktop, or cancel here.')],
        desktopOnly: true,
        deny: {
          label: tr('Cancel'),
          answer: { kind: 'system_permission_cancel' },
        },
      };
  }
}
