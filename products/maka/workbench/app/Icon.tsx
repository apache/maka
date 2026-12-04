// Canvas drawing adapted from NSH Gallery icons.tsx (Apache-2.0).
// Copyright 2026 Longbridge <https://longbridge.com>.
// Material Symbols geometry is Apache-2.0 (Google LLC); Lucide geometry is ISC / Feather MIT; see LICENSE.

import { Canvas, Path2D, Text, type CanvasRenderingContext2D } from 'nsh';
import { platform } from 'nsh';
import { lucide, type LucideElement } from './lucide';
import { materialSymbols } from './materialSymbols';

/** Crisp 24x24 geometric stroked icons harmonized to Material Symbols weight 300. */
const customVectors = {
  bot: [
    { tag: 'path', d: 'M12 8V4H8' },
    { tag: 'rect', x: 4, y: 8, width: 16, height: 12, rx: 3 },
    { tag: 'line', x1: 2, y1: 14, x2: 4, y2: 14 },
    { tag: 'line', x1: 20, y1: 14, x2: 22, y2: 14 },
    { tag: 'line', x1: 9.5, y1: 13, x2: 9.5, y2: 15.2 },
    { tag: 'line', x1: 14.5, y1: 13, x2: 14.5, y2: 15.2 },
  ],
  plug: [
    { tag: 'path', d: 'M12 22v-5' },
    { tag: 'path', d: 'M9 8V2' },
    { tag: 'path', d: 'M15 8V2' },
    { tag: 'path', d: 'M18 8v5a6 6 0 0 1-12 0V8Z' },
  ],
  puzzle: [
    { tag: 'rect', x: 3, y: 3, width: 7.5, height: 7.5, rx: 1.8 },
    { tag: 'rect', x: 13.5, y: 3, width: 7.5, height: 7.5, rx: 1.8 },
    { tag: 'rect', x: 3, y: 13.5, width: 7.5, height: 7.5, rx: 1.8 },
    { tag: 'path', d: 'M17.25 13.5v7.5' },
    { tag: 'path', d: 'M13.5 17.25h7.5' },
  ],
  store: [
    { tag: 'path', d: 'M3 9.5 4.8 4.5A1.5 1.5 0 0 1 6.2 3.5h11.6a1.5 1.5 0 0 1 1.4 1l1.8 5' },
    { tag: 'path', d: 'M3 9.5a3 3 0 0 0 6 0 3 3 0 0 0 6 0 3 3 0 0 0 6 0' },
    { tag: 'path', d: 'M5 12v7a1.5 1.5 0 0 0 1.5 1.5h11A1.5 1.5 0 0 0 19 19v-7' },
  ],
  remote: [
    { tag: 'circle', cx: 12, cy: 12, r: 2 },
    { tag: 'path', d: 'M16.24 7.76a6 6 0 0 1 0 8.48' },
    { tag: 'path', d: 'M7.76 16.24a6 6 0 0 1 0-8.48' },
    { tag: 'path', d: 'M19.07 4.93a10 10 0 0 1 0 14.14' },
    { tag: 'path', d: 'M4.93 19.07a10 10 0 0 1 0-14.14' },
  ],
} satisfies Record<string, LucideElement[]>;

const icons = {
  book: { lucide: 'book', glyph: '📖' },
  back: { material: 'keyboard_arrow_left', glyph: '‹' },
  sidebar: { material: 'dock_to_right', glyph: '◫' },
  split: { material: 'view_column_2', glyph: '◫' },
  sidebarCollapse: { material: 'left_panel_close', glyph: '◁' },
  sidebarExpand: { material: 'left_panel_open', glyph: '▷' },
  plus: { material: 'add', glyph: '+' },
  minus: { material: 'remove', glyph: '−' },
  send: { material: 'arrow_upward', glyph: '↑' },
  stop: { material: 'stop', glyph: '■' },
  pause: { material: 'pause', glyph: 'Ⅱ' },
  play: { material: 'play_arrow', glyph: '▶' },
  close: { material: 'close', glyph: '×' },
  down: { material: 'keyboard_arrow_down', glyph: '⌄' },
  up: { material: 'keyboard_arrow_up', glyph: '⌃' },
  right: { material: 'keyboard_arrow_right', glyph: '›' },
  search: { material: 'search', glyph: '⌕' },
  settings: { material: 'settings', glyph: '⚙' },
  folder: { material: 'folder', glyph: '📁' },
  refresh: { material: 'refresh', glyph: '↻' },
  file: { material: 'draft', glyph: '📄' },
  terminal: { material: 'terminal', glyph: '⌁' },
  command: { material: 'keyboard_command_key', glyph: '⌘' },
  copy: { material: 'content_copy', glyph: '⧉' },
  archive: { material: 'archive', glyph: '▤' },
  pin: { material: 'keep', glyph: '📌' },
  trash: { material: 'delete', glyph: '⌫' },
  wrap: { material: 'wrap_text', glyph: '↵' },
  nowrap: { material: 'arrow_right_alt', glyph: '→' },
  code: { material: 'code', glyph: '⌘' },
  markdown: { material: 'markdown', glyph: 'M' },
  check: { material: 'check', glyph: '✓' },
  more: { material: 'more_horiz', glyph: '⋯' },
  latest: { material: 'arrow_downward', glyph: '↓' },
  paperclip: { material: 'attach_file', glyph: '📎' },
  queue: { material: 'playlist_add', glyph: '≡' },
  edit: { material: 'edit', glyph: '✎' },
  image: { material: 'image', glyph: '▧' },
  expand: { material: 'open_in_full', glyph: '⛶' },
  fork: { material: 'fork_right', glyph: '⑂' },
  goal: { material: 'flag', glyph: '◎' },
  children: { material: 'account_tree', glyph: '⊢' },
  compaction: { material: 'unfold_less', glyph: '⇕' },
  readOnly: { material: 'visibility', glyph: '◉' },
  workspaceWrite: { material: 'edit_document', glyph: '✎' },
  sandboxOff: { material: 'remove_moderator', glyph: '◇' },
  approval: { material: 'back_hand', glyph: '✋' },
  shield: { material: 'shield', glyph: '◇' },
  lock: { material: 'lock', glyph: '▣' },
  activity: { material: 'schedule', glyph: '◌' },
  bot: { vector: 'bot', glyph: '◌' },
  plug: { vector: 'plug', glyph: '∞' },
  puzzle: { vector: 'puzzle', glyph: '▢' },
  store: { vector: 'store', glyph: '▤' },
  remote: { vector: 'remote', glyph: '◎' },
  conversation: { material: 'chat_bubble', glyph: '▱' },
  user: { material: 'person', glyph: '●' },
  inbox: { material: 'inbox', glyph: '?' },
  thinking: { material: 'psychology', glyph: '◌' },
  statusRecorded: { material: 'radio_button_checked', glyph: '●' },
  statusSuccess: { material: 'check_circle', glyph: '✓' },
  statusError: { material: 'cancel', glyph: '×' },
  statusUnknown: { material: 'help', glyph: '?' },
  statusStopped: { material: 'pause_circle', glyph: 'Ⅱ' },
  statusDispatched: { material: 'arrow_circle_up', glyph: '↑' },
  statusPending: { material: 'radio_button_unchecked', glyph: '○' },
  loader: { material: 'progress_activity', glyph: '◌' },
  // Drawn as a small solid dot below; the Material circle is only its fallback.
  unread: { material: 'circle', glyph: '●' },
  app: { material: 'web_asset', glyph: '▢' },
  calculator: { material: 'calculate', glyph: '=' },
  mic: { material: 'mic', glyph: '🎙' },
  camera: { material: 'photo_camera', glyph: '◉' },
  clipboard: { material: 'assignment', glyph: '▤' },
  link: { material: 'link', glyph: '∞' },
  note: { material: 'sticky_note_2', glyph: '▭' },
  snippet: { material: 'format_quote', glyph: '❝' },
  symbol: { material: 'tag', glyph: '#' },
  rectangle: { material: 'rectangle', glyph: '□' },
  ellipse: { material: 'circle', glyph: '○' },
  arrow: { material: 'north_east', glyph: '↗' },
  pen: { material: 'draw', glyph: '✎' },
  marker: { material: 'ink_highlighter', glyph: '▌' },
  text: { material: 'title', glyph: 'T' },
  mosaic: { material: 'grid_on', glyph: '▦' },
  number: { material: 'counter_1', glyph: '①' },
  undo: { material: 'undo', glyph: '↶' },
  redo: { material: 'redo', glyph: '↷' },
  download: { material: 'download', glyph: '↓' },
  cpu: { material: 'memory', glyph: '▣' },
  panelRight: { material: 'dock_to_left', glyph: '◫' },
  panelRightClose: { material: 'right_panel_close', glyph: '▷' },
  panelRightOpen: { material: 'right_panel_open', glyph: '◁' },
  inspector: { material: 'list_alt', glyph: '▤' },
  pullRequest: { material: 'pull_request', glyph: '⊶' },
  // Material Symbols has no Git branch; keep Lucide's, stroked at the Material weight.
  gitBranch: { lucide: 'git-branch', glyph: '⑂' },
  gitCommit: { material: 'commit', glyph: '●' },
  diff: { material: 'difference', glyph: '±' },
  minimize: { material: 'close_fullscreen', glyph: '⤡' },
  globe: { material: 'language', glyph: '⊕' },
  eye: { material: 'visibility', glyph: '◉' },
  eyeOff: { material: 'visibility_off', glyph: '◌' },
  rooms: { material: 'group', glyph: '◎' },
  smilePlus: { material: 'add_reaction', glyph: '☺' },
  reply: { material: 'reply', glyph: '↩' },
  warning: { material: 'warning', glyph: '!' },
  info: { material: 'info', glyph: 'i' },
  ask: { material: 'contact_support', glyph: '❝' },
  folderOpen: { material: 'folder_open', glyph: '□' },
  squarePen: { material: 'edit_square', glyph: '✎' },
} satisfies Record<
  string,
  | { material: keyof typeof materialSymbols; glyph: string }
  | { lucide: keyof typeof lucide; glyph: string }
  | { vector: keyof typeof customVectors; glyph: string }
>;

/** Transport controls retain their filled affordance. */
const alwaysFilled = new Set<string>(['play', 'stop', 'pause']);

/** Optical stroke width on a 24-point grid (~1px at 16px, bolder when active/filled). */
const lucideLineWidth = 1.45;
const lucideFilledLineWidth = 1.8;

const paths = new Map<string, Path2D>();
function path(d: string): Path2D {
  let cached = paths.get(d);
  if (!cached) {
    cached = new Path2D(d);
    paths.set(d, cached);
  }
  return cached;
}

const pointLists = new Map<string, number[]>();
function points(list: string): number[] {
  let cached = pointLists.get(list);
  if (!cached) {
    cached = list
      .trim()
      .split(/[\s,]+/)
      .map(Number);
    pointLists.set(list, cached);
  }
  return cached;
}

/** Draws one element as Lucide's SVG does: stroked, never filled. */
function draw(cx: CanvasRenderingContext2D, el: LucideElement) {
  switch (el.tag) {
    case 'path':
      cx.stroke(path(el.d));
      return;
    case 'circle':
      cx.beginPath();
      cx.arc(el.cx, el.cy, el.r, 0, Math.PI * 2);
      break;
    case 'ellipse':
      cx.beginPath();
      cx.ellipse(el.cx, el.cy, el.rx, el.ry, 0, 0, Math.PI * 2);
      break;
    case 'rect':
      cx.beginPath();
      cx.roundRect(el.x, el.y, el.width, el.height, el.rx ?? 0);
      break;
    case 'line':
      cx.beginPath();
      cx.moveTo(el.x1, el.y1);
      cx.lineTo(el.x2, el.y2);
      break;
    case 'polyline':
    case 'polygon': {
      const p = points(el.points);
      cx.beginPath();
      cx.moveTo(p[0], p[1]);
      for (let i = 2; i < p.length; i += 2) cx.lineTo(p[i], p[i + 1]);
      if (el.tag === 'polygon') cx.closePath();
      break;
    }
  }
  cx.stroke();
}

export type IconName = keyof typeof icons;

/**
 * Material Symbols Rounded (weight 300) icon. `filled` draws the filled variant, used
 * for selected and active states.
 */
export function Icon(props: { name: IconName; color: string; size?: number; filled?: boolean }) {
  if (platform.idiom === 'terminal')
    return (
      <Text
        accessibilityElementsHidden
        style={[
          {
            width: 16,
            height: 16,
            lineHeight: 16,
            color: props.color,
            textAlign: 'center',
            flexShrink: 0,
          },
          { userSelect: 'none', pointerEvents: 'none' },
        ]}
      >
        {icons[props.name].glyph}
      </Text>
    );
  return (
    <Canvas
      accessibilityElementsHidden
      style={[
        { width: props.size ?? 16, height: props.size ?? 16, flexShrink: 0 },
        { pointerEvents: 'none' },
      ]}
      draw={(cx) => {
        const size = props.size ?? 16;
        cx.fillStyle = props.color;
        cx.strokeStyle = props.color;
        if (props.name === 'unread') {
          cx.scale(size / 24, size / 24);
          cx.beginPath();
          cx.arc(12, 12, 3.75, 0, Math.PI * 2);
          cx.fill();
          return;
        }
        const spec = icons[props.name];
        if ('lucide' in spec || 'vector' in spec) {
          cx.scale(size / 24, size / 24);
          cx.lineWidth = props.filled ? lucideFilledLineWidth : lucideLineWidth;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          const elements =
            'lucide' in spec
              ? (lucide[spec.lucide] as LucideElement[])
              : customVectors[spec.vector];
          for (const el of elements) draw(cx, el);
          return;
        }
        const symbol = materialSymbols[spec.material];
        cx.scale(size / 960, size / 960);
        cx.translate(0, 960);
        cx.fill(path(props.filled || alwaysFilled.has(props.name) ? symbol.fill : symbol.outline));
      }}
    />
  );
}
