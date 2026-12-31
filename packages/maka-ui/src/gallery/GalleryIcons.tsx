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

import { Canvas, Path2D, type CanvasRenderingContext2D, type JSX } from 'nsh';

type StrokeSpec = readonly string[];

const ICON_PATHS: Record<string, StrokeSpec> = {
  grid: ['M3 3h7v7H3z', 'M14 3h7v7h-7z', 'M14 14h7v7h-7z', 'M3 14h7v7H3z'],
  palette: [
    'M12 3a9 9 0 1 0 0 18h1.5a2.5 2.5 0 0 0 0-5H12a2 2 0 0 1-2-2v-.5',
    'M8.5 10.5h.01',
    'M12 7.5h.01',
    'M15.5 10.5h.01',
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
  refresh: ['M20 11a8 8 0 1 0 2 5.3', 'M20 4v7h-7'],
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

const ALIASES: Record<string, string> = {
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

/**
 * Standalone Canvas vector icon renderer for the Native UI Gallery.
 * Deliberately decoupled from workbench/app internals so the Gallery proves
 * @maka-agent/ui + UiContext.ui works cleanly in any independent host.
 */
export function GalleryIcon(props: {
  readonly name: string;
  readonly size?: number;
  readonly color?: string;
}): JSX.Element {
  const size = () => props.size ?? 14;
  const color = () => props.color ?? '#888888';
  const paths = () => {
    const key = ALIASES[props.name] ?? props.name;
    return ICON_PATHS[key] ?? ICON_PATHS.app;
  };

  return (
    <Canvas
      style={{ width: size(), height: size(), flexShrink: 0 }}
      draw={(ctx: CanvasRenderingContext2D, dim: { width: number; height: number }) => {
        ctx.clearRect(0, 0, dim.width, dim.height);
        ctx.save();
        ctx.scale(dim.width / 24, dim.height / 24);
        ctx.strokeStyle = color();
        ctx.lineWidth = 1.85;
        ctx.lineCap = 'round';
        ctx.lineJoin = 'round';
        for (const d of paths()) {
          ctx.stroke(new Path2D(d));
        }
        ctx.restore();
      }}
    />
  );
}
