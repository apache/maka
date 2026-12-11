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

export function supportsFileSearch(os: string) {
  return os === 'macos' || os === 'windows';
}

export type Translate = (key: string, params?: Readonly<Record<string, string | number>>) => string;

export interface FileTrashDescriptor {
  readonly title: string;
  readonly confirm: string;
}

export function pathLabel(path: string, os: string) {
  const windows = os === 'windows';
  const slash = Math.max(path.lastIndexOf('/'), windows ? path.lastIndexOf('\\') : -1);
  const parent = slash < 0 ? '' : path.slice(0, slash);
  return {
    title: path.slice(slash + 1),
    detail: windows
      ? /^[A-Za-z]:$/.test(parent)
        ? path.slice(0, slash + 1)
        : parent
      : parent.replace(/^\/Users\/[^/]+/, '~'),
  };
}

export function isSameOrChildPath(candidate: string, target: string, os: string): boolean {
  if (os === 'windows') {
    const normalizedCandidate = candidate.replace(/\//g, '\\').toLowerCase();
    const normalizedTarget = target.replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();
    return (
      normalizedCandidate === normalizedTarget ||
      normalizedCandidate.startsWith(`${normalizedTarget}\\`)
    );
  }
  const normalizedTarget = target.replace(/\/+$/, '');
  return candidate === normalizedTarget || candidate.startsWith(`${normalizedTarget}/`);
}

export function fileTrashDescriptor(
  path: string,
  os: string,
  translate: Translate,
): FileTrashDescriptor {
  const { title, detail } = pathLabel(path, os);
  const location = detail || path;
  if (os === 'windows') {
    return {
      title: translate('Move to Recycle Bin'),
      confirm: translate(
        'Move {name} ({path}) to the Recycle Bin? You can restore it from the Recycle Bin later.',
        { name: title, path: location },
      ),
    };
  }
  return {
    title: translate('Move to Trash'),
    confirm: translate(
      'Move {name} ({path}) to the Trash? You can restore it from the Trash later.',
      { name: title, path: location },
    ),
  };
}
