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

export type GalleryIconStrokeSpec = readonly string[];

/** Centered 24x24 vector icon paths used by the standalone Native UI Gallery host. */
export const GALLERY_ICON_PATHS: Record<string, GalleryIconStrokeSpec> = {
  grid: ['M3 3h7v7H3z', 'M14 3h7v7h-7z', 'M14 14h7v7h-7z', 'M3 14h7v7H3z'],
  palette: [
    'M12 22A10 10 0 0 1 12 2A10 9 0 0 1 22 11A5 5 0 0 1 17 16H14.75A1.75 1.75 0 0 0 13.35 18.8L13.65 19.2A1.75 1.75 0 0 1 12.25 22Z',
    'M8.5 10.5h.01',
    'M12 7.5h.01',
    'M16.5 10.5h.01',
    'M7.5 14.5h.01',
  ],
  layers: ['M12 3L3 8l9 5 9-5-9-5z', 'M3 13l9 5 9-5', 'M3 17.5l9 5 9-5'],
  sliders: ['M4 7h16', 'M4 12h16', 'M4 17h16', 'M9 5v4', 'M15 10v4', 'M11 15v4'],
  sparkles: [
    'M12 3l1.8 4.6L18.5 9.5l-4.7 1.9L12 16l-1.8-4.6L5.5 9.5l4.7-1.9L12 3z',
    'M19 15l.8 2 2 .8-2 .8-.8 2-.8-2-2-.8 2-.8.8-2z',
  ],
  shield: ['M12 3l7 3v5c0 4.5-3 8.2-7 10-4-1.8-7-5.5-7-10V6l7-3z', 'M9 12l2 2 4-4'],
  check: ['M5 12.5l4.5 4.5L19 7.5'],
  close: ['M6 6l12 12', 'M18 6L6 18'],
  x: ['M6 6l12 12', 'M18 6L6 18'],
  search: ['M11 5a6 6 0 1 0 0 12 6 6 0 0 0 0-12z', 'M20 20l-4.2-4.2'],
  plus: ['M12 5v14', 'M5 12h14'],
  trash: ['M4 7h16', 'M9 7V4h6v3', 'M6 7l1 13h10l1-13', 'M10 11v6', 'M14 11v6'],
  archive: ['M3 6h18v4H3z', 'M5 10v10h14V10', 'M10 14h4'],
  refresh: ['M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8', 'M21 3v5h-5'],
  loader: ['M21 12a9 9 0 1 1-6.219-8.56'],
  info: ['M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z', 'M12 11v5', 'M12 8h.01'],
  warning: ['M12 4L3 19h18L12 4z', 'M12 10v4', 'M12 17h.01'],
  danger: ['M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z', 'M12 8v5', 'M12 16h.01'],
  sun: [
    'M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8z',
    'M12 2v2',
    'M12 20v2',
    'M4.9 4.9l1.4 1.4',
    'M17.7 17.7l1.4 1.4',
    'M2 12h2',
    'M20 12h2',
    'M4.9 19.1l1.4-1.4',
    'M17.7 6.3l1.4-1.4',
  ],
  moon: ['M19 14.5A7.5 7.5 0 0 1 9.5 5a7.5 7.5 0 1 0 9.5 9.5z'],
  terminal: ['M4 6h16v12H4z', 'M8 10l2.5 2L8 14', 'M12.5 14h3.5'],
  play: ['M8 6l10 6-10 6V6z'],
  pause: ['M8 6v12', 'M16 6v12'],
  down: ['M6 9l6 6 6-6'],
  right: ['M9 6l6 6-6 6'],
  bell: ['M18 15H6l1.5-2.5V9.5a4.5 4.5 0 0 1 9 0v3L18 15z', 'M10 18a2 2 0 0 0 4 0'],
  settings: [
    'M12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z',
    'M12 3v2',
    'M12 19v2',
    'M4.9 4.9l1.4 1.4',
    'M17.7 17.7l1.4 1.4',
    'M3 12h2',
    'M19 12h2',
    'M4.9 19.1l1.4-1.4',
    'M17.7 6.3l1.4-1.4',
  ],
  app: ['M5 5h14v14H5z', 'M9 9h6v6H9z'],
};

export const GALLERY_ICON_ALIASES: Record<string, string> = {
  alertTriangle: 'warning',
  alertCircle: 'danger',
  checkCircle: 'check',
  chevronDown: 'down',
  chevronRight: 'right',
  chevron_down: 'down',
  chevron_right: 'right',
  error: 'danger',
  help: 'info',
  delete: 'trash',
  undo: 'refresh',
  retry: 'refresh',
  clear: 'close',
  dismiss: 'close',
  filter: 'sliders',
  browser: 'app',
  code: 'terminal',
};

export function hasGalleryIcon(name: string): boolean {
  const key = GALLERY_ICON_ALIASES[name] ?? name;
  return Object.prototype.hasOwnProperty.call(GALLERY_ICON_PATHS, key);
}

export function resolveGalleryIconPaths(name: string): GalleryIconStrokeSpec {
  const key = GALLERY_ICON_ALIASES[name] ?? name;
  return GALLERY_ICON_PATHS[key] ?? GALLERY_ICON_PATHS.app;
}
