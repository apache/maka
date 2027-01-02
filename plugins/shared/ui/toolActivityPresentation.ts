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

import type { DisplayText } from '../../../packages/plugin-sdk/src/index.js';
import { useUiRuntime } from '@maka-agent/ui';
import type { IconName } from '../../../products/maka/workbench/app/Icon';
import { displayText, tr } from './locale';
import { scriptReply } from '../scriptReply';
import { resolveToolPresentation } from '../runtimeSnapshotCardCore';
import {
  cardFamily,
  providerSearchKey,
  record,
  type ToolProjection,
  type ToolSection,
} from './toolCards';
export { resolveToolPresentation };
import { sessionToolPresentations } from './toolSessionActivity';
import { deploymentToolPresentations } from './toolDeploymentActivity';
import { nativeToolPresentations } from './toolNativeActivity';
import { serviceToolPresentations } from './toolServiceActivity';

type ToolIcon = IconName;
export type ActivityFieldContext = {
  returned: boolean;
  sessionTitle?(id: string): string | undefined;
};

type ActivityField = (
  value: unknown,
  context: ActivityFieldContext,
) => ToolSection[] | ToolProjection | null;

export type ActivityPresentation = {
  title: () => string;
  icon: ToolIcon;
  arguments?: ActivityField;
  result?: ActivityField;
};

const workspaceTitles = {
  read: ['Read file', 'file'],
  write: ['Write file', 'edit'],
  edit: ['Edit file', 'edit'],
  patch: ['Patch file', 'edit'],
  glob: ['Find files', 'search'],
  grep: ['Search files', 'search'],
  execute: ['Run command', 'terminal'],
  processRead: ['Read process output', 'terminal'],
  stdin: ['Send process input', 'terminal'],
  stop: ['Stop process', 'terminal'],
  fetch: ['Read web page', 'link'],
  webSearch: ['Search the web', 'globe'],
} as const;

const presentations: ReadonlyMap<string, ActivityPresentation> = new Map(
  Object.entries({
    ...sessionToolPresentations,
    ...deploymentToolPresentations,
    ...nativeToolPresentations,
    ...serviceToolPresentations,
  }),
);

export function activityPresentation(key: string | null | undefined) {
  return key ? presentations.get(key) : undefined;
}

type ToolRendererDeclaration = {
  kind: 'tool_renderer';
  title?: DisplayText | null;
  icon?: string | null;
};

export type ToolRendererLookup = {
  renderer(
    presentation: string | null | undefined,
  ): { declaration: ToolRendererDeclaration | { kind: string } } | undefined;
};

function rendererDeclaration(
  key: string | null | undefined,
  plugins: ToolRendererLookup | null | undefined,
): ToolRendererDeclaration | undefined {
  const declaration = plugins?.renderer(key)?.declaration;
  return declaration?.kind === 'tool_renderer'
    ? (declaration as ToolRendererDeclaration)
    : undefined;
}

export function rendererTitle(
  key: string | null | undefined,
  plugins: ToolRendererLookup | null | undefined,
): string | undefined {
  const declared = rendererDeclaration(key, plugins)?.title;
  return declared ? displayText(declared) : undefined;
}

export function activityTitle(
  tool:
    | {
        title?: DisplayText | null;
        name?: string;
        origin?: string | null;
        source?: string | null;
        presentation?: string | null;
      }
    | null
    | undefined,
  plugins?: ToolRendererLookup | null,
): string {
  const presentation = resolveToolPresentation(tool);
  if (presentation === providerSearchKey)
    return [tr('Search the web'), tool?.title && displayText(tool.title)]
      .filter(Boolean)
      .join(' · ');
  if (tool?.title) return displayText(tool.title);
  const declaredTitle = rendererDeclaration(presentation, plugins)?.title;
  if (declaredTitle) return displayText(declaredTitle);
  const descriptor = activityPresentation(presentation);
  if (descriptor) return descriptor.title();
  const family = cardFamily(presentation);
  return family ? tr(workspaceTitles[family][0]) : (tool?.name ?? tr('Tool'));
}

export function activityIcon(
  key: string | null | undefined,
  plugins?: ToolRendererLookup | null,
): ToolIcon {
  const declaredIcon = rendererDeclaration(key, plugins)?.icon;
  if (declaredIcon && (useUiRuntime().hasIcon?.(declaredIcon) ?? false)) {
    return declaredIcon as IconName;
  }
  const descriptor = activityPresentation(key);
  if (descriptor) return descriptor.icon;
  const family = cardFamily(key);
  return family ? workspaceTitles[family][1] : 'activity';
}

export function activityFailure(original: unknown): ToolProjection | null {
  // A script's failure is inside its reply; the reply itself is not the reason.
  const script = scriptReply(original);
  if (script?.failed && script.diagnostic) return { kind: 'failure', message: script.diagnostic };
  const value = record(original);
  const receipt = record(value?.receipt);
  const outcome = receipt?.kind === 'recorded' ? record(receipt.outcome) : undefined;
  const failure = outcome?.kind === 'returned' ? record(outcome.result) : undefined;
  const message =
    value?.kind === 'failed'
      ? value.message
      : failure?.kind === 'failure'
        ? failure.diagnostic
        : outcome?.kind === 'not_executed'
          ? tr('This action was not run.')
          : value?.kind === 'text'
            ? value.text
            : original;
  if (typeof message !== 'string' || !message.trim()) return null;
  return {
    kind: 'failure',
    message: readableFailureMessage(message),
  };
}

const SESSION_UNAVAILABLE_DIAGNOSTIC =
  'Session or Room was not found or is archived; check the ID with SessionList';

const FAILURE_MESSAGE_KEYS = {
  scheduler_disabled: 'Automations are disabled in settings.',
  scheduler_authorization_changed: 'Target conversation settings changed. Edit and save to resume.',
  scheduler_task_missing: 'This automation no longer exists.',
  scheduler_trigger_pending: 'This automation is delivering a message. Try again in a moment.',
  scheduler_task_not_ready: 'This automation is not ready to run right now.',
  scheduler_execution_unavailable:
    'The target conversation is unavailable. Edit to pick an active conversation.',
  scheduler_task_terminal: 'Finished automations cannot be edited.',
} as const;

function readableFailureMessage(message: string): string {
  if (message === 'agent_session_unavailable' || message === SESSION_UNAVAILABLE_DIAGNOSTIC) {
    return tr('Conversation is unavailable');
  }
  if (Object.hasOwn(FAILURE_MESSAGE_KEYS, message)) {
    return tr(FAILURE_MESSAGE_KEYS[message as keyof typeof FAILURE_MESSAGE_KEYS]);
  }
  return message;
}

export function activityProjection(
  presentation: ActivityPresentation,
  field: 'arguments' | 'result',
  original: unknown,
  context: ActivityFieldContext,
): ToolProjection | null {
  let value = original;
  if (field === 'result') {
    const envelope = record(original);
    if (envelope?.kind === 'failed' && typeof envelope.message === 'string')
      return { kind: 'failure', message: readableFailureMessage(envelope.message) };
    if (envelope?.kind === 'completed' && 'value' in envelope) value = envelope.value;
  }
  const projected = presentation[field]?.(value, context);
  return Array.isArray(projected) ? { kind: 'sections', sections: projected } : (projected ?? null);
}
