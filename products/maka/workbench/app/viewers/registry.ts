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

export type BuiltinFileViewerId = 'csv';

export type FileViewMode = 'preview' | 'source';

export type BuiltinFileViewerDescriptor = {
  readonly id: BuiltinFileViewerId;
  /** Lowercase dot-prefixed extensions handled by this built-in viewer. */
  readonly extensions: readonly string[];
  /** Locale key for the preview mode segment button. */
  readonly labelKey: 'Table';
};

export const BUILTIN_FILE_VIEWERS: readonly BuiltinFileViewerDescriptor[] = [
  {
    id: 'csv',
    extensions: ['.csv', '.tsv'],
    labelKey: 'Table',
  },
];

const VIEWERS_BY_EXTENSION = new Map<string, BuiltinFileViewerDescriptor>(
  BUILTIN_FILE_VIEWERS.flatMap((viewer) =>
    viewer.extensions.map((ext) => [ext.toLowerCase(), viewer] as const),
  ),
);

/**
 * Extract the lowercase file extension (including the leading dot) from a file name or path.
 * Returns an empty string for files without an extension or dotfiles like `.csv`.
 */
export function extractFileExtension(nameOrPath: string): string {
  const trimmed = nameOrPath.trim();
  if (!trimmed) return '';
  const slash = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  const base = slash >= 0 ? trimmed.slice(slash + 1) : trimmed;
  const dot = base.lastIndexOf('.');
  if (dot <= 0 || dot === base.length - 1) return '';
  return base.slice(dot).toLowerCase();
}

/**
 * Look up a built-in preview viewer for a file name/path.
 * External Stage plugins claiming an extension via `stageForExtension` are dispatched earlier
 * in `stage/resources.ts` and always retain precedence.
 */
export function matchBuiltinFileViewer(fileName: string): BuiltinFileViewerDescriptor | null {
  const ext = extractFileExtension(fileName);
  if (!ext) return null;
  return VIEWERS_BY_EXTENSION.get(ext) ?? null;
}

/**
 * Choose the initial display mode when opening a file in `CurrentFile`.
 * Files with an explicit line anchor open in source view for code/line navigation;
 * otherwise files with a matching built-in viewer open in preview mode.
 */
export function defaultFileViewMode(
  viewer: BuiltinFileViewerDescriptor | null,
  hasAnchor: boolean,
): FileViewMode {
  if (viewer !== null && !hasAnchor) return 'preview';
  return 'source';
}
