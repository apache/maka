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

// The groups and their order follow the Electron appearance settings page.
export const appIconGroups = [
  { id: 'mascot', icons: ['default', 'mono'] },
  { id: 'blue', icons: ['sky', 'cyan', 'ice', 'pale-inverted'] },
  { id: 'contrast', icons: ['ink', 'paper', 'graphite'] },
  { id: 'pencil', icons: ['pencil-kraft', 'pencil-sky', 'pencil-navy'] },
  { id: 'mountain', icons: ['alpine', 'dusk', 'night', 'forest'] },
  { id: 'dark', icons: ['midnight', 'carbon', 'slate', 'obsidian'] },
  { id: 'neon', icons: ['neon-cyan', 'matrix', 'magenta', 'amber-crt'] },
  { id: 'muted', icons: ['clay', 'sage', 'dust', 'fog'] },
  { id: 'warm', icons: ['sunset', 'amber', 'terracotta'] },
  { id: 'nature', icons: ['ocean', 'moss', 'desert', 'glacier'] },
  { id: 'metal', icons: ['gold', 'chrome'] },
  { id: 'highContrast', icons: ['mono-black', 'mono-white', 'hazard'] },
] as const;

type Builtin = (typeof appIconGroups)[number]['icons'][number];
type Group = (typeof appIconGroups)[number]['id'] | 'custom';
const builtinIds = new Set<string>(appIconGroups.flatMap(({ icons }) => [...icons] as Builtin[]));
function isBuiltin(id: string): id is Builtin {
  return builtinIds.has(id);
}
export const appIconLabel = (id: string) =>
  tr(isBuiltin(id) ? `appIcon.label.${id}` : 'appIcon.label.custom');
export const appIconHelp = (id: string) =>
  tr(isBuiltin(id) ? `appIcon.help.${id}` : 'appIcon.help.custom');
export const appIconGroupLabel = (id: Group) => tr(`appIcon.group.${id}`);
