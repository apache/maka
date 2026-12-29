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

export function hostSourceLabel(host: SavedHostItem): 'Maka Server' | 'WebSocket' | 'Paired' {
  return host.mirrored ? 'Maka Server' : host.ephemeral ? 'WebSocket' : 'Paired';
}

export function duplicateHostNames(hosts: readonly SavedHostItem[]): Set<string> {
  const seen = new Set<string>();
  const duplicates = new Set<string>();
  for (const host of hosts) {
    const name = host.hostName.trim().toLowerCase();
    if (seen.has(name)) duplicates.add(name);
    seen.add(name);
  }
  return duplicates;
}
