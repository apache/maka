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

import { tr } from './locale';
import {
  backendName,
  selectionForChoice,
  thinkingLevel,
  type BackendIdentity,
  type ModelDetails,
} from './modelSelectionCore.ts';

export {
  availableSpeeds,
  backendName,
  effectiveThinkingLevel,
  groupModelChoices,
  nativeModelSelection,
  resolveScopedCreateBackend,
  routeKey,
  sameBackend,
  sameRoute,
  selectionForChoice,
  serviceTier,
  sourceGroupKey,
  speedCaption,
  thinkingLevel,
  unsupportedThinkingLevel,
  withThinkingLevel,
  type BackendIdentity,
  type ModelBackend,
  type ModelChoice,
  type ModelDetails,
  type ModelSourceGroup,
} from './modelSelectionCore.ts';

export function modelCaption(backend: BackendIdentity, details: ModelDetails): string {
  if (backend === null) return tr('Choose a model');
  if (details.kind === 'ready' && selectionForChoice(backend, details.choice))
    return details.choice.hostName
      ? `${details.choice.label} · ${details.choice.hostName} · ${details.choice.sourceName}`
      : `${details.choice.label} · ${details.choice.sourceName}`;
  if (details.kind === 'loading' && details.label) return details.label;
  return details.kind === 'unavailable'
    ? tr('{model} · Unavailable', { model: backendName(backend) })
    : backendName(backend);
}

export function effortLabel(level: string): string {
  switch (level) {
    case 'off':
      return tr('Off');
    case 'minimal':
      return tr('Minimal');
    case 'low':
      return tr('Low');
    case 'medium':
      return tr('Medium');
    case 'high':
      return tr('High');
    case 'xhigh':
      return tr('Extra high');
    case 'max':
      return tr('Max');
    case 'ultra':
      return tr('Ultra');
    default:
      return level;
  }
}

export function effortCaption(backend: BackendIdentity, details: ModelDetails): string {
  const choice =
    details.kind === 'ready' && selectionForChoice(backend, details.choice) ? details.choice : null;
  const level = thinkingLevel(choice ? selectionForChoice(backend, choice) : backend);
  if (level === null)
    return choice?.defaultThinkingLevel ? effortLabel(choice.defaultThinkingLevel) : '';
  const label = effortLabel(level);
  return choice && !choice.thinkingLevels.includes(level)
    ? tr('{level} · Unavailable', { level: label })
    : label;
}
