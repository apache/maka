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

export type ExportImageTheme = 'follow' | 'light' | 'dark';

export type ResolvedExportImageTheme = 'light' | 'dark';

export const DEFAULT_EXPORT_IMAGE_THEME: ExportImageTheme = 'follow';

export const exportImageThemes: readonly ExportImageTheme[] = ['follow', 'light', 'dark'];

export function parseExportImageTheme(value: unknown): ExportImageTheme {
  if (value === 'follow' || value === 'light' || value === 'dark') return value;
  return DEFAULT_EXPORT_IMAGE_THEME;
}

export function resolveExportImageTheme(
  preference: ExportImageTheme,
  appIsDark: boolean,
): ResolvedExportImageTheme {
  if (preference === 'light' || preference === 'dark') return preference;
  return appIsDark ? 'dark' : 'light';
}

export function isExportImageDark(preference: ExportImageTheme, appIsDark: boolean): boolean {
  return resolveExportImageTheme(preference, appIsDark) === 'dark';
}

export function exportMermaidTheme(theme: ResolvedExportImageTheme) {
  return theme === 'dark'
    ? {
        background: '#161920',
        text: '#eceef2',
        muted: '#8f96a6',
        secondary: '#8f96a6',
        surface: '#1b2029',
        raised: '#20242e',
        line: '#3b4354',
        accent: '#6ea8fe',
        danger: '#f87171',
      }
    : {
        background: '#ffffff',
        text: '#18181b',
        muted: '#6b7280',
        secondary: '#6b7280',
        surface: '#f8fafc',
        raised: '#ffffff',
        line: '#cbd5e1',
        accent: '#1d4ed8',
        danger: '#dc2626',
      };
}
