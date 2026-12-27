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

import type { MenuButtonItem } from 'nsh/base';
import type { AgentModelChoice } from '../bridge';

export type ModelChoice = AgentModelChoice & { displayLabel?: string };

export interface MenuOption<T extends string = string> {
  id: T;
  label: string;
  source?: { key: string; name: string; label: string; modelId: string };
}

export function modelOption(choice: ModelChoice, id: string): MenuOption {
  const { selection, sourceName, hostName, label } = choice;
  const host = choice.hostRootId ?? null;
  const source =
    selection.kind === 'model'
      ? {
          key: JSON.stringify(['model', selection.hostRootId ?? host, selection.connectionId]),
          modelId: selection.modelId,
        }
      : {
          key: JSON.stringify([
            'executor',
            selection.selection.hostRootId ?? host,
            selection.selection.executor,
            selection.selection.settings.runtime,
          ]),
          modelId: selection.selection.settings.model ?? selection.selection.executor,
        };
  return {
    id,
    label: choice.displayLabel ?? label,
    source: { ...source, name: hostName ? `${hostName} · ${sourceName}` : sourceName, label },
  };
}

export function choiceMenuItems(
  options: readonly MenuOption[],
  selected?: string,
): MenuButtonItem[] {
  const groups = new Map<string, MenuOption[]>();
  for (const option of options) {
    if (!option.source) continue;
    const group = groups.get(option.source.key);
    if (group) group.push(option);
    else groups.set(option.source.key, [option]);
  }
  const actions = (rows: readonly MenuOption[], nested = false) => {
    const counts = new Map<string, number>();
    const labelOf = (row: MenuOption) => (nested && row.source ? row.source.label : row.label);
    for (const row of rows) {
      if (!row.source) continue;
      const label = labelOf(row);
      counts.set(label, (counts.get(label) ?? 0) + 1);
    }
    return rows.map((row) => {
      const label = labelOf(row);
      return {
        id: row.id,
        label: row.source && counts.get(label)! > 1 ? `${label} · ${row.source.modelId}` : label,
        checked: row.id === selected,
        singleSelection: true,
      };
    });
  };
  if (groups.size < 2) return actions(options);
  const items: MenuButtonItem[] = actions(options.filter((row) => !row.source));
  const names = new Map<string, number>();
  for (const [key, rows] of groups) {
    const name = rows[0].source!.name;
    const ordinal = (names.get(name) ?? 0) + 1;
    names.set(name, ordinal);
    items.push({
      id: 'source:' + key,
      label: ordinal === 1 ? name : `${name} (${ordinal})`,
      items: actions(rows, true),
    });
  }
  return items;
}
