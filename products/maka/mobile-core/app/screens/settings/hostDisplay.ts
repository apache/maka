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

import type { SavedHostItem } from '../../bridge';

export function hostSourceLabels(host: SavedHostItem): ('Maka Server' | 'Paired')[] {
  return [
    ...(host.mirrored ? (['Maka Server'] as const) : []),
    ...(host.paired ? (['Paired'] as const) : []),
  ];
}

export function duplicateHostIds(hosts: readonly SavedHostItem[]): Map<string, string> {
  const groups = new Map<string, string[]>();
  for (const host of hosts) {
    const name = host.hostName.trim().toLowerCase();
    const roots = groups.get(name) ?? [];
    roots.push(host.rootId);
    groups.set(name, roots);
  }
  const ids = new Map<string, string>();
  for (const roots of groups.values()) {
    if (roots.length < 2) continue;
    const short = new Map<string, string[]>();
    for (const root of roots) {
      const label = root.length > 10 ? `${root.slice(0, 4)}…${root.slice(-4)}` : root;
      const matches = short.get(label) ?? [];
      matches.push(root);
      short.set(label, matches);
    }
    for (const [label, matches] of short) {
      matches.sort().forEach((root, index) => {
        ids.set(root, matches.length > 1 ? `${label} (${index + 1})` : label);
      });
    }
  }
  return ids;
}
