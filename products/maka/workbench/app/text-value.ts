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

import type { MessageKey } from './locale';

export type UiTextValues = Readonly<Record<string, UiText | number>>;
export type UiText = string | { readonly key: MessageKey; readonly values?: UiTextValues };

/** Authored interface text keeps its identity; external text remains opaque. */
export const message = (key: MessageKey, values?: UiTextValues): Exclude<UiText, string> => ({
  key,
  values,
});

export const UI_ERROR_BRAND = Symbol.for('maka.ui.UiError');
export const ACTION_PENDING_BRAND = Symbol.for('maka.ui.ActionPending');

export interface UiErrorLike extends Error {
  readonly [UI_ERROR_BRAND]: true;
  readonly text: UiText;
}

export function isUiText(value: unknown, active?: Set<object>): value is UiText {
  if (typeof value === 'string') return true;
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  if (active?.has(value)) return false;
  const candidate = value as { key?: unknown; values?: unknown };
  if (typeof candidate.key !== 'string' || candidate.key.length === 0) return false;
  if (candidate.values === undefined) return true;
  if (
    typeof candidate.values !== 'object' ||
    candidate.values === null ||
    Array.isArray(candidate.values)
  ) {
    return false;
  }
  const seen = active ?? new Set<object>();
  seen.add(value);
  try {
    if (seen.has(candidate.values)) return false;
    seen.add(candidate.values);
    try {
      for (const part of Object.values(candidate.values)) {
        if (typeof part === 'number') continue;
        if (!isUiText(part, seen)) return false;
      }
      return true;
    } finally {
      seen.delete(candidate.values);
    }
  } finally {
    seen.delete(value);
  }
}

export function isUiError(reason: unknown): reason is UiErrorLike {
  if (typeof reason !== 'object' || reason === null) return false;
  if ((reason as Record<symbol, unknown>)[UI_ERROR_BRAND] !== true) return false;
  return (
    typeof (reason as { message?: unknown }).message === 'string' &&
    isUiText((reason as { text?: unknown }).text)
  );
}

/** The original action is still being checked by its owner. */
export class ActionPending extends Error {
  readonly [ACTION_PENDING_BRAND] = true as const;
  static [Symbol.hasInstance](value: unknown): boolean {
    if (this !== ActionPending) {
      return Boolean(Function.prototype[Symbol.hasInstance].call(this, value));
    }
    return (
      Boolean(Function.prototype[Symbol.hasInstance].call(this, value)) || isActionPending(value)
    );
  }
}

export function isActionPending(reason: unknown): reason is ActionPending {
  if (typeof reason !== 'object' || reason === null) return false;
  if ((reason as Record<symbol, unknown>)[ACTION_PENDING_BRAND] !== true) return false;
  return typeof (reason as { message?: unknown }).message === 'string';
}

export const errorMessage = (reason: unknown): string =>
  reason instanceof Error ? reason.message : String(reason);

export function isObservationCancelled(reason: unknown): boolean {
  const detail = errorMessage(reason);
  return (
    detail === 'client subscription cancelled' ||
    detail === 'original Host registration is no longer available' ||
    detail === 'agent_closed' ||
    detail.endsWith('_observation_cancelled') ||
    detail.endsWith('_observation_closed')
  );
}

export function errorText(reason: unknown, fallback: MessageKey, values?: UiTextValues): UiText {
  if (isActionPending(reason)) return '';
  if (isUiError(reason)) return reason.text;
  const detail = errorMessage(reason);
  if (!detail) return '';
  if (isObservationCancelled(reason)) return message('Connection interrupted. Your draft is kept.');
  switch (detail) {
    case 'client journal still has active preparation':
    case 'client operation ended before dispatch':
      return '';
    case 'agent_reveal_missing':
      return message('This file no longer exists.');
    case 'agent_files_private':
      return message('This conversation cannot read that path.');
    case 'files_hard_link':
      return message(
        'This file has multiple hard links. Saving would break the link between them.',
      );
    case 'downloads_read_denied':
      return message(
        'Allow Maka to read Downloads in System Settings > Privacy & Security > Files and Folders.',
      );
    case 'selected_file_permission_denied':
      return message(
        'Maka does not have permission to read that file. Allow access in System Settings or save a copy to an accessible folder.',
      );

    case 'scheduler_disabled':
      return message('Automations are disabled in settings.');
    case 'scheduler_authorization_changed':
      return message('Target conversation settings changed. Edit and save to resume.');
    case 'scheduler_task_missing':
      return message('This automation no longer exists.');
    case 'scheduler_trigger_pending':
      return message('This automation is delivering a message. Try again in a moment.');
    case 'scheduler_task_not_ready':
      return message('This automation is not ready to run right now.');
    case 'scheduler_execution_unavailable':
      return message(
        'The target conversation is unavailable. Edit to pick an active conversation.',
      );
    case 'scheduler_task_terminal':
      return message('Finished automations cannot be edited.');
    case 'one-shot trigger must be in the future':
      return message('Automation time must be in the future');
    case 'expiry must be a future timestamp':
      return message('Expiry time must be in the future');
    case 'agent_store_unavailable':
      return message('Conversation data is temporarily unavailable. Try reconnecting.');
    case 'agent_catalog_unavailable':
      return message('Conversation list is temporarily unavailable. Try reconnecting.');
    case 'database connection closed before accepting the operation':
      return message('Connection interrupted. Reconnect to continue; your draft is kept.');
    default:
      // The fallback names the action and the detail says why, so a model
      // refusal and a lost connection do not read the same.
      console.warn(fallback, detail);
      return message('{message} {detail}', { message: message(fallback, values), detail });
  }
}
