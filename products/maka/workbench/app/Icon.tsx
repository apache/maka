// Canvas drawing adapted from NSH Gallery icons.tsx (Apache-2.0).
// Copyright 2026 Longbridge <https://longbridge.com>.
// Material Symbols geometry is Apache-2.0 (Google LLC); Lucide geometry is ISC / Feather MIT; see LICENSE.

import { bakaOutlinePath } from './BakaAvatarArt';
import { Canvas, Path2D, Text, type CanvasRenderingContext2D } from 'nsh';
import { platform } from 'nsh';
import { lucide, type LucideElement } from './lucide';
import { materialSymbols } from './materialSymbols';

const icons = {
  book: { material: 'menu_book', glyph: '📖' },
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
  filter: { material: 'tune', glyph: '⊶' },
  settings: { material: 'settings', glyph: '⚙' },
  folder: { material: 'folder', glyph: '📁' },
  folderPlus: { material: 'folder', glyph: '⊞' },
  refresh: { material: 'refresh', glyph: '↻' },
  file: { material: 'draft', glyph: '📄' },
  terminal: { material: 'terminal', glyph: '⌁' },
  command: { material: 'keyboard_command_key', glyph: '⌘' },
  copy: { material: 'content_copy', glyph: '⧉' },
  archive: { material: 'archive', glyph: '▤' },
  pin: { material: 'keep', glyph: '📌' },
  star: { material: 'star', glyph: '☆' },
  trash: { material: 'delete', glyph: '⌫' },
  wrap: { material: 'wrap_text', glyph: '↵' },
  nowrap: { material: 'arrow_right_alt', glyph: '→' },
  code: { material: 'code', glyph: '⌘' },
  markdown: { material: 'markdown', glyph: 'M' },
  check: { material: 'check', glyph: '✓' },
  // Drawn as double checkmarks below; the Material check is only its fallback.
  doneAll: { material: 'check', glyph: '✓✓' },
  more: { material: 'more_horiz', glyph: '⋯' },
  latest: { material: 'arrow_downward', glyph: '↓' },
  paperclip: { material: 'attach_file', glyph: '📎' },
  queue: { material: 'playlist_add', glyph: '≡' },
  edit: { material: 'edit', glyph: '✎' },
  image: { material: 'image', glyph: '▧' },
  audio: { material: 'mic', glyph: '♪' },
  video: { material: 'play_arrow', glyph: '▶' },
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
  bot: { material: 'smart_toy', glyph: '◌' },
  // Drawn as a custom rounded Makka-style glyph below; the Material smart_toy is only its fallback.
  baka: { material: 'smart_toy', glyph: '◌' },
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
  micOff: { material: 'mic', glyph: 'M' },
  speaker: { material: 'mic', glyph: 'S' },
  keyboard: { material: 'edit', glyph: '⌨' },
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
  mute: { material: 'circle', glyph: '⊘' },
  smilePlus: { material: 'add_reaction', glyph: '☺' },
  reply: { material: 'reply', glyph: '↩' },
  warning: { material: 'warning', glyph: '!' },
  info: { material: 'info', glyph: 'i' },
  ask: { material: 'contact_support', glyph: '❝' },
  folderOpen: { material: 'folder_open', glyph: '□' },
  squarePen: { material: 'edit_square', glyph: '✎' },
  computer: { material: 'laptop_mac', glyph: '▢' },
  phone: { material: 'mobile_2', glyph: '▯' },
  qr: { material: 'qr_code_2', glyph: '▦' },
} satisfies Record<
  string,
  | { material: keyof typeof materialSymbols; glyph: string }
  | { lucide: keyof typeof lucide; glyph: string }
>;

/** Transport controls retain their filled affordance. */
const alwaysFilled = new Set<string>(['play', 'stop', 'pause']);

/** Stroke width matching Material Symbols weight 500 (about 68/960) on Lucide's 24-point grid. */
const lucideLineWidth = 1.7;

const bakaEyesPath =
  'M 9.05 12.83 C 9.69 12.83 10.20 13.51 10.20 14.35 C 10.20 15.19 9.69 15.87 9.05 15.87 C 8.41 15.87 7.90 15.19 7.90 14.35 C 7.90 13.51 8.41 12.83 9.05 12.83 Z M 14.95 12.83 C 15.59 12.83 16.10 13.51 16.10 14.35 C 16.10 15.19 15.59 15.87 14.95 15.87 C 14.31 15.87 13.80 15.19 13.80 14.35 C 13.80 13.51 14.31 12.83 14.95 12.83 Z';
const bakaFilledPath =
  'M 12 2.55 C 13.75 2.55 14.95 3.75 14.95 5.25 C 14.95 6.20 14.60 6.95 14.70 7.50 C 17.35 7.80 18.95 9.15 19.25 10.90 C 20.95 10.80 22.05 11.95 22.05 13.55 C 22.05 15.15 20.85 16.30 19.05 16.15 C 18.25 19.25 15.50 21.10 12.00 21.10 C 8.50 21.10 5.75 19.25 4.95 16.15 C 3.15 16.30 1.95 15.15 1.95 13.55 C 1.95 11.95 3.05 10.80 4.75 10.90 C 5.05 9.15 6.65 7.80 9.30 7.50 C 9.40 6.95 9.05 6.20 9.05 5.25 C 9.05 3.75 10.25 2.55 12.00 2.55 Z M 9.05 12.71 C 8.36 12.71 7.81 13.44 7.81 14.35 C 7.81 15.26 8.36 15.99 9.05 15.99 C 9.74 15.99 10.29 15.26 10.29 14.35 C 10.29 13.44 9.74 12.71 9.05 12.71 Z M 14.95 12.71 C 14.26 12.71 13.71 13.44 13.71 14.35 C 13.71 15.26 14.26 15.99 14.95 15.99 C 15.64 15.99 16.19 15.26 16.19 14.35 C 16.19 13.44 15.64 12.71 14.95 12.71 Z';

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

export function isIconName(name: string): name is IconName {
  return Object.hasOwn(icons, name);
}

/**
 * Material Symbols Rounded (weight 500) icon. `filled` draws the filled variant, used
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
        {props.name === 'star' && props.filled ? '★' : icons[props.name].glyph}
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
        if (props.name === 'folderPlus') {
          cx.scale(size / 24, size / 24);
          cx.lineWidth = lucideLineWidth;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          cx.stroke(
            path(
              'M2 6a2 2 0 0 1 2-2h5l3 3h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z M9 13.5h6 M12 10.5v6',
            ),
          );
          return;
        }
        if (props.name === 'doneAll') {
          cx.scale(size / 24, size / 24);
          cx.lineWidth = lucideLineWidth;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          cx.stroke(path('M18 6 7 17l-5-5'));
          cx.stroke(path('m22 10-7.5 7.5L13 16'));
          return;
        }
        if (props.name === 'keyboard') {
          cx.scale(size / 24, size / 24);
          cx.lineWidth = lucideLineWidth;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          cx.stroke(
            path(
              'M4 6h16a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2Z M6 10h.01 M10 10h.01 M14 10h.01 M18 10h.01 M8 14h8',
            ),
          );
          return;
        }
        if (props.name === 'micOff' || props.name === 'speaker') {
          cx.scale(size / 24, size / 24);
          cx.lineWidth = lucideLineWidth;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          cx.stroke(
            path(
              props.name === 'speaker'
                ? 'M3 9h4l5-5v16l-5-5H3Z M16 9q3 3 0 6 M19 6q6 6 0 12'
                : 'M3 3l18 18 M9 5a3 3 0 0 1 6 0v6 M9 9v2a3 3 0 0 0 4 3 M5 11a7 7 0 0 0 11 6 M19 11l-.5 2 M12 18v3 M9 21h6',
            ),
          );
          return;
        }
        if (props.name === 'mute') {
          cx.scale(size / 24, size / 24);
          cx.lineWidth = lucideLineWidth;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          cx.stroke(path('M8.7 3A6 6 0 0 1 18 8a21.3 21.3 0 0 0 .6 5'));
          cx.stroke(path('M17 17H3s3-2 3-9a4.67 4.67 0 0 1 .3-1.5'));
          cx.stroke(path('M10.3 21a1.94 1.94 0 0 0 3.4 0'));
          cx.stroke(path('m2 2 20 20'));
          return;
        }
        if (props.name === 'baka') {
          cx.scale(size / 24, size / 24);
          if (props.filled) {
            cx.translate(12, 12);
            cx.scale(1.042, 1.042);
            cx.translate(-12, -12);
            cx.fill(path(bakaFilledPath));
          } else {
            cx.lineWidth = lucideLineWidth;
            cx.lineCap = 'round';
            cx.lineJoin = 'round';
            cx.stroke(path(bakaOutlinePath));
            cx.fill(path(bakaEyesPath));
          }
          return;
        }
        const spec = icons[props.name];
        if ('lucide' in spec) {
          cx.scale(size / 24, size / 24);
          cx.lineWidth = lucideLineWidth;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          for (const el of lucide[spec.lucide] as LucideElement[]) draw(cx, el);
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
