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

export type SettingsTabStatusTone = 'success' | 'warning' | 'danger';

export interface SettingsTabKeyItem {
  readonly key: string;
  readonly disabled?: boolean | undefined;
}

export function nextSettingsTabKey(
  items: readonly SettingsTabKeyItem[],
  currentKey: string | null,
  key: string,
): string | null {
  const enabled = items.filter((item) => !item.disabled);
  if (enabled.length === 0) return null;
  const currentIndex =
    currentKey === null ? -1 : enabled.findIndex((item) => item.key === currentKey);
  let target: SettingsTabKeyItem | undefined;
  switch (key) {
    case 'ArrowRight':
      target = currentIndex < 0 ? enabled[0] : enabled[(currentIndex + 1) % enabled.length];
      break;
    case 'ArrowLeft':
      target =
        currentIndex < 0
          ? enabled[enabled.length - 1]
          : enabled[(currentIndex - 1 + enabled.length) % enabled.length];
      break;
    case 'Home':
      target = enabled[0];
      break;
    case 'End':
      target = enabled[enabled.length - 1];
      break;
    default:
      return null;
  }
  if (!target || target.key === currentKey) return null;
  return target.key;
}

export function rovingTabKey(
  items: readonly SettingsTabKeyItem[],
  activeKey: string | null,
): string | null {
  if (activeKey !== null) {
    const active = items.find((item) => item.key === activeKey && !item.disabled);
    if (active) return active.key;
  }
  return items.find((item) => !item.disabled)?.key ?? null;
}
