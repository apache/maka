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

export interface InstalledApplicationEntry {
  readonly path: string;
  readonly localizedName?: string | null | undefined;
  readonly removable?: boolean | undefined;
}

export type ApplicationTrashMessageKey =
  | 'Move to Trash'
  | 'Move {app} to the Trash?'
  | 'Quit {app} and move it to the Trash?';

export type Translate = (
  key: ApplicationTrashMessageKey,
  params?: Readonly<Record<string, string | number>>,
) => string;

export interface ApplicationTrashDescriptor {
  readonly title: string;
  readonly confirm: string;
}

export function macApplicationTrashDescriptor(
  app: InstalledApplicationEntry,
  running: boolean,
  translate: Translate,
): ApplicationTrashDescriptor | null {
  if (!app.removable) return null;
  const name = applicationDisplayName(app);
  return {
    title: translate('Move to Trash'),
    confirm: running
      ? translate('Quit {app} and move it to the Trash?', { app: name })
      : translate('Move {app} to the Trash?', { app: name }),
  };
}

export function applicationFileName(path: string): string {
  const slash = path.lastIndexOf('/');
  const base = slash >= 0 ? path.slice(slash + 1) : path;
  return base.toLowerCase().endsWith('.app') ? base.slice(0, -'.app'.length) : base;
}

export function applicationDisplayName(app: InstalledApplicationEntry): string {
  const localized = app.localizedName?.trim();
  return localized ? localized : applicationFileName(app.path);
}

export function applicationSearchTerms(app: InstalledApplicationEntry): readonly string[] {
  const fileName = applicationFileName(app.path);
  const localized = app.localizedName?.trim();
  if (!localized) return [fileName];
  if (localized.toLowerCase() === fileName.toLowerCase()) return [localized];
  return [localized, fileName];
}

export function applicationListsEqual<T>(
  prev: readonly T[],
  next: readonly T[],
  sameItem: (a: T, b: T) => boolean,
): boolean {
  if (prev.length !== next.length) return false;
  for (let i = 0; i < prev.length; i++) {
    if (!sameItem(prev[i], next[i])) return false;
  }
  return true;
}
