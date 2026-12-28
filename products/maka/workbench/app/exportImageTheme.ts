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

const DARK_EXPORT_PALETTE = {
  scheme: 'dark' as const,
  outerBg: '#0d0f13',
  cardBg: '#161920',
  cardBorder: '#262b36',
  cardShadow: '0 8px 28px rgba(0, 0, 0, 0.36)',
  text: '#eceef2',
  muted: '#8f96a6',
  divider: '#232833',
  userMsgBg: '#1b1f29',
  userAvatarBg: '#252b38',
  userAvatarFg: '#d6dce8',
  aiAvatarBg: '#1c2a42',
  aiAvatarFg: '#7ab3ff',
  bakaAvatarBg: '#132c29',
  bakaAvatarFg: '#5eead4',
  pillBg: '#20242e',
  pillBorder: '#2e3442',
  codeBg: '#222733',
  preBg: '#11141a',
  preBorder: '#252a36',
  preHeaderBg: '#181c24',
  quoteBorder: '#3b4354',
  quoteBg: '#1a1e27',
  tableBorder: '#2a303d',
  tableHeadBg: '#1b2029',
  link: '#6ea8fe',
  diagramRaised: '#20242e',
  diagramDanger: '#f87171',
};

const LIGHT_EXPORT_PALETTE = {
  scheme: 'light' as const,
  outerBg: '#f3f4f6',
  cardBg: '#ffffff',
  cardBorder: '#e4e7ec',
  cardShadow: '0 1px 2px rgba(16, 24, 40, 0.04), 0 8px 24px rgba(16, 24, 40, 0.06)',
  text: '#18181b',
  muted: '#6b7280',
  divider: '#eceef2',
  userMsgBg: '#f8fafc',
  userAvatarBg: '#eef0f4',
  userAvatarFg: '#374151',
  aiAvatarBg: '#ebf3ff',
  aiAvatarFg: '#1d4ed8',
  bakaAvatarBg: '#e7f7f2',
  bakaAvatarFg: '#0f766e',
  pillBg: '#f4f5f7',
  pillBorder: '#e5e7eb',
  codeBg: '#f3f4f6',
  preBg: '#f8fafc',
  preBorder: '#e5e7eb',
  preHeaderBg: '#f1f5f9',
  quoteBorder: '#cbd5e1',
  quoteBg: '#f8fafc',
  tableBorder: '#e2e8f0',
  tableHeadBg: '#f8fafc',
  link: '#1d4ed8',
  diagramRaised: '#ffffff',
  diagramDanger: '#dc2626',
};

export function exportImagePalette(theme: ResolvedExportImageTheme) {
  return theme === 'dark' ? DARK_EXPORT_PALETTE : LIGHT_EXPORT_PALETTE;
}

export function exportMermaidTheme(theme: ResolvedExportImageTheme) {
  const palette = exportImagePalette(theme);
  return {
    background: palette.cardBg,
    text: palette.text,
    muted: palette.muted,
    secondary: palette.muted,
    surface: palette.tableHeadBg,
    raised: palette.diagramRaised,
    line: palette.quoteBorder,
    accent: palette.link,
    danger: palette.diagramDanger,
  };
}
