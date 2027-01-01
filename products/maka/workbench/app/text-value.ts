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

const UI_ERROR_BRAND = Symbol.for('maka.ui.UiError');
const ACTION_PENDING_BRAND = Symbol.for('maka.ui.ActionPending');

function hasBrand(value: unknown, brand: symbol): value is Record<PropertyKey, unknown> {
  return (
    typeof value === 'object' &&
    value !== null &&
    (value as Record<symbol, unknown>)[brand] === true
  );
}

const UI_TEXT_RENDERER_KEY = Symbol.for('maka.ui.renderText');

type UiTextRenderer = (value: UiText) => string;

export function formatFallbackText(value: UiText): string {
  if (typeof value === 'string') return value;
  if (!value.values) return value.key;
  return value.key.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, name: string) => {
    if (!Object.hasOwn(value.values!, name)) return match;
    const part = value.values![name];
    return typeof part === 'number' ? String(part) : formatFallbackText(part);
  });
}

export function setUiTextRenderer(renderer: UiTextRenderer | null): void {
  const host = globalThis as Record<symbol, unknown>;
  if (renderer) host[UI_TEXT_RENDERER_KEY] = renderer;
  else delete host[UI_TEXT_RENDERER_KEY];
}

function activeUiTextRenderer(): UiTextRenderer {
  const registered = (globalThis as Record<symbol, unknown>)[UI_TEXT_RENDERER_KEY];
  return typeof registered === 'function' ? (registered as UiTextRenderer) : formatFallbackText;
}

export class UiError extends Error {
  readonly [UI_ERROR_BRAND] = true as const;
  readonly text: UiText;
  constructor(key: MessageKey, values?: UiTextValues) {
    const text = message(key, values);
    super(activeUiTextRenderer()(text));
    this.text = text;
  }
  static [Symbol.hasInstance](value: unknown): boolean {
    if (this !== UiError) {
      return Boolean(Function.prototype[Symbol.hasInstance].call(this, value));
    }
    return (
      Boolean(Function.prototype[Symbol.hasInstance].call(this, value)) ||
      (hasBrand(value, UI_ERROR_BRAND) &&
        (typeof value.text === 'string' ||
          (typeof value.text === 'object' &&
            value.text !== null &&
            typeof (value.text as { key?: unknown }).key === 'string')))
    );
  }
}

/** The original action is still being checked by its owner. */
export class ActionPending extends Error {
  readonly [ACTION_PENDING_BRAND] = true as const;
  static [Symbol.hasInstance](value: unknown): boolean {
    if (this !== ActionPending) {
      return Boolean(Function.prototype[Symbol.hasInstance].call(this, value));
    }
    return (
      Boolean(Function.prototype[Symbol.hasInstance].call(this, value)) ||
      hasBrand(value, ACTION_PENDING_BRAND)
    );
  }
}

export function errorText(reason: unknown, fallback: MessageKey, values?: UiTextValues): UiText {
  if (reason instanceof ActionPending) return '';
  if (reason instanceof UiError) return reason.text;
  const detail = errorMessage(reason);
  if (!detail) return '';
  if (isObservationCancelled(reason)) return message('Connection interrupted. Your draft is kept.');
  switch (detail) {
    case 'client journal still has active preparation':
    case 'client operation ended before dispatch':
      return '';
    case 'agent_reveal_missing':
      return message('This file no longer exists.');
    case 'open_path_directory':
      return message('Folders cannot be opened in the default app. Reveal this item instead.');
    case 'open_path_unsupported':
      return message('Only regular files can be opened in the default app.');
    case 'agent_files_private':
      return message('This conversation cannot read that path.');
    case 'agent_files_permission_denied':
      return message('Maka does not have permission to read that path.');
    case 'agent_files_not_found':
      return message('This path no longer exists.');
    case 'agent_files_not_directory':
      return message('This path is no longer a directory.');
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
