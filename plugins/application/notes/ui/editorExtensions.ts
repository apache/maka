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

import {
  command,
  defineExtension,
  insertContent,
  markdown,
  RichEditorPlugin,
  StarterKit,
  suggestion,
  TableKit,
  type RichEditorSession,
  type RichExtension,
  type RichExtensionClass,
  type RichPluginSpec,
} from 'nsh/base';
import type { IconName } from '../../../../products/maka/workbench/app/Icon';
import { tr, type MessageKey } from '../../../../products/maka/workbench/app/locale';
import { createCalloutBlockView, type CalloutBlockCallbacks } from './blocks/CalloutBlockView';
import { createCanvasBlockView, type CanvasBlockCallbacks } from './blocks/CanvasBlockView';
import { createCodeRefBlockView, type CodeRefCallbacks } from './blocks/CodeRefBlockView';
import { createMathBlockView, type MathBlockCallbacks } from './blocks/MathBlockView';
import { createMermaidBlockView, type MermaidBlockCallbacks } from './blocks/MermaidBlockView';
import { createSpecBlockView, type SpecBlockCallbacks } from './blocks/SpecBlockView';
import { createVideoBlockView, type VideoBlockCallbacks } from './blocks/VideoBlockView';
import { createWebEmbedBlockView, type WebEmbedCallbacks } from './blocks/WebEmbedBlockView';

export interface SlashItem {
  readonly id: string;
  readonly label: MessageKey;
  readonly detail: MessageKey;
  readonly icon: IconName;
  readonly keywords: string;
  readonly run: (editor: RichEditorSession) => void;
}

const DEFAULT_SPEC_TEMPLATE = JSON.stringify(
  {
    root: 'metrics',
    elements: {
      metrics: {
        type: 'Stack',
        props: { direction: 'horizontal', gap: 'md' },
        children: ['m1', 'm2'],
      },
      m1: {
        type: 'Metric',
        props: { label: 'Metric A', value: '99.9%', change: '+0.4%', trend: 'up' },
      },
      m2: {
        type: 'Metric',
        props: { label: 'Latency', value: '42 ms', change: '-8 ms', trend: 'up' },
      },
    },
  },
  null,
  2,
);

export const SLASH_ITEMS: readonly SlashItem[] = [
  {
    id: 'h1',
    label: 'Heading 1',
    detail: 'Large section heading',
    icon: 'note',
    keywords: 'h1 heading title',
    run: (e) => e.run(command('toggleHeading', { level: 1 })),
  },
  {
    id: 'h2',
    label: 'Heading 2',
    detail: 'Subsection heading',
    icon: 'note',
    keywords: 'h2 heading subtitle',
    run: (e) => e.run(command('toggleHeading', { level: 2 })),
  },
  {
    id: 'h3',
    label: 'Heading 3',
    detail: 'Small heading',
    icon: 'note',
    keywords: 'h3 heading',
    run: (e) => e.run(command('toggleHeading', { level: 3 })),
  },
  {
    id: 'bullet',
    label: 'Bullet List',
    detail: 'Simple bulleted items',
    icon: 'queue',
    keywords: 'bullet list ul',
    run: (e) => e.run(command('toggleBulletList')),
  },
  {
    id: 'ordered',
    label: 'Numbered List',
    detail: 'Ordered step list',
    icon: 'number',
    keywords: 'ordered numbered list ol',
    run: (e) => e.run(command('toggleOrderedList')),
  },
  {
    id: 'todo',
    label: 'Task Checklist',
    detail: 'Checkable to-do items',
    icon: 'check',
    keywords: 'todo task checklist checkbox',
    run: (e) => e.run(command('toggleTaskList')),
  },
  {
    id: 'quote',
    label: 'Blockquote',
    detail: 'Quoted excerpt',
    icon: 'note',
    keywords: 'quote blockquote',
    run: (e) => e.run(command('toggleBlockquote')),
  },
  {
    id: 'code',
    label: 'Code Block',
    detail: 'Fenced syntax block',
    icon: 'code',
    keywords: 'code fence snippet',
    run: (e) => e.run(command('toggleCodeBlock')),
  },
  {
    id: 'table',
    label: 'Table',
    detail: '3x3 Markdown table',
    icon: 'mosaic',
    keywords: 'table grid',
    run: (e) => e.run(command('insertTable', { rows: 3, cols: 3, withHeaderRow: true })),
  },
  {
    id: 'divider',
    label: 'Divider',
    detail: 'Horizontal separator',
    icon: 'minus',
    keywords: 'hr divider line rule',
    run: (e) => e.run(command('setHorizontalRule')),
  },
  {
    id: 'callout',
    label: 'Callout',
    detail: 'Highlighted note or warning',
    icon: 'info',
    keywords: 'callout note info warn alert',
    run: (e) =>
      e.run(
        insertContent({
          type: 'makaCallout',
          attrs: { tone: 'info', text: tr('Key takeaway or Agent note…') },
        }),
      ),
  },
  {
    id: 'video',
    label: 'Video Player',
    detail: 'Native AVPlayer + @MM:SS bookmarks',
    icon: 'play',
    keywords: 'video media mp4 mov avplayer',
    run: (e) =>
      e.run(
        insertContent({
          type: 'makaVideo',
          attrs: { src: '', title: '', poster: '', markersJson: '[]' },
        }),
      ),
  },
  {
    id: 'spec',
    label: 'Live Chart / Spec',
    detail: 'Interactive Maka SpecView dashboard',
    icon: 'app',
    keywords: 'spec chart metric dashboard ui',
    run: (e) =>
      e.run(
        insertContent({
          type: 'makaSpec',
          attrs: { source: DEFAULT_SPEC_TEMPLATE },
        }),
      ),
  },
  {
    id: 'coderef',
    label: 'Live Code Reference',
    detail: 'Synced workspace source snippet',
    icon: 'code',
    keywords: 'code ref workspace snippet file',
    run: (e) =>
      e.run(
        insertContent({
          type: 'makaCodeRef',
          attrs: { path: '', startLine: 1, endLine: 40 },
        }),
      ),
  },
  {
    id: 'canvas',
    label: 'Sketch Canvas',
    detail: 'Native freehand vector sketch pad',
    icon: 'pen',
    keywords: 'canvas sketch draw diagram whiteboard',
    run: (e) =>
      e.run(
        insertContent({
          type: 'makaCanvas',
          attrs: { strokesJson: '[]' },
        }),
      ),
  },
  {
    id: 'mermaid',
    label: 'Mermaid diagram',
    detail: 'Flowchart, sequence or architecture diagram',
    icon: 'children',
    keywords: 'mermaid diagram flowchart sequence architecture graph',
    run: (e) =>
      e.run(
        insertContent({
          type: 'makaMermaid',
          attrs: { source: 'flowchart LR\n  A[Idea] --> B[Design]\n  B --> C[Ship]' },
        }),
      ),
  },
  {
    id: 'math',
    label: 'Math Formula',
    detail: 'LaTeX display equation block',
    icon: 'calculator',
    keywords: 'math latex formula equation tex katex',
    run: (e) =>
      e.run(
        insertContent({
          type: 'makaMath',
          attrs: { source: 'E = mc^2' },
        }),
      ),
  },
  {
    id: 'web',
    label: 'Web Embed',
    detail: 'Click-to-activate native WebView card',
    icon: 'globe',
    keywords: 'web embed link preview webview',
    run: (e) =>
      e.run(
        insertContent({
          type: 'makaWeb',
          attrs: { url: '', title: '' },
        }),
      ),
  },
];

export function buildNotesEditorConfig(callbacks: {
  video: VideoBlockCallbacks;
  codeRef: CodeRefCallbacks;
  mermaid?: MermaidBlockCallbacks;
  math?: MathBlockCallbacks;
  canvas?: CanvasBlockCallbacks;
  webEmbed?: WebEmbedCallbacks;
  spec?: SpecBlockCallbacks;
  callout?: CalloutBlockCallbacks;
}): {
  extensions: (RichExtension | RichExtensionClass)[];
  plugins: (RichPluginSpec | RichEditorPlugin)[];
} {
  const VideoNodeView = createVideoBlockView(callbacks.video);
  const CodeRefNodeView = createCodeRefBlockView(callbacks.codeRef);
  const MermaidNodeView = createMermaidBlockView(callbacks.mermaid);
  const MathNodeView = createMathBlockView(callbacks.math);
  const CanvasNodeView = createCanvasBlockView(callbacks.canvas);
  const WebEmbedNodeView = createWebEmbedBlockView(callbacks.webEmbed);
  const SpecNodeView = createSpecBlockView(callbacks.spec);
  const CalloutNodeView = createCalloutBlockView(callbacks.callout);

  const MakaVideoExtension = defineExtension({
    name: 'makaVideo',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        src: { default: '' },
        title: { default: '' },
        poster: { default: '' },
        markersJson: { default: '[]' },
      },
    },
    addNodeView: () => VideoNodeView,
  });

  const MakaSpecExtension = defineExtension({
    name: 'makaSpec',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        source: { default: DEFAULT_SPEC_TEMPLATE },
      },
    },
    addNodeView: () => SpecNodeView,
  });

  const MakaCalloutExtension = defineExtension({
    name: 'makaCallout',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        tone: { default: 'info' },
        text: { default: '' },
      },
    },
    addNodeView: () => CalloutNodeView,
  });

  const MakaCodeRefExtension = defineExtension({
    name: 'makaCodeRef',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        path: { default: '' },
        startLine: { default: 1 },
        endLine: { default: 25 },
        label: { default: '' },
      },
    },
    addNodeView: () => CodeRefNodeView,
  });

  const MakaCanvasExtension = defineExtension({
    name: 'makaCanvas',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        title: { default: '' },
        strokesJson: { default: '[]' },
      },
    },
    addNodeView: () => CanvasNodeView,
  });

  const MakaWebExtension = defineExtension({
    name: 'makaWeb',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        url: { default: '' },
        title: { default: '' },
      },
    },
    addNodeView: () => WebEmbedNodeView,
  });

  const MakaMermaidExtension = defineExtension({
    name: 'makaMermaid',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        source: { default: '' },
      },
    },
    addNodeView: () => MermaidNodeView,
  });

  const MakaMathExtension = defineExtension({
    name: 'makaMath',
    node: {
      group: 'block',
      atom: true,
      selectable: true,
      attrs: {
        source: { default: '' },
        delimiter: { default: 'dollar' },
      },
    },
    addNodeView: () => MathNodeView,
  });

  // Priority 1000 ranks suggestion key handling above StarterKit's keymap so Enter selects items
  // instead of splitting the paragraph.
  const NotesSuggestionsExtension = defineExtension({
    name: 'notesSuggestions',
    priority: 1000,
    addProseMirrorPlugins: () => [
      suggestion({
        key: 'slash',
        char: '/',
        allowSpaces: false,
        captureKeys: ['ArrowUp', 'ArrowDown', 'Enter'],
      }),
      suggestion({
        key: 'wikilink',
        char: '[[',
        allowSpaces: true,
        captureKeys: ['ArrowUp', 'ArrowDown', 'Enter'],
      }),
    ],
  });

  const agentReviewPlugin = new RichEditorPlugin('agent-review');
  const findPlugin = new RichEditorPlugin('notes-find');
  const linksPlugin = new RichEditorPlugin('notes-links');

  return {
    extensions: [
      StarterKit.configure({
        heading: { levels: [1, 2, 3, 4, 5, 6] },
        codeBlockHighlight: {},
      }),
      TableKit,
      NotesSuggestionsExtension,
      MakaVideoExtension,
      MakaSpecExtension,
      MakaCalloutExtension,
      MakaCodeRefExtension,
      MakaCanvasExtension,
      MakaWebExtension,
      MakaMermaidExtension,
      MakaMathExtension,
    ],
    plugins: [markdown(), agentReviewPlugin, findPlugin, linksPlugin],
  };
}
