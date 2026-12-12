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

import { mount, signal, View } from 'nsh';
import type {
  AgentHistorySourcePage,
  AgentHistorySourceRead,
  HistoryTool,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { Row } from '../../app/history';
import type { UiRuntime } from '../../../../../packages/plugin-sdk/src/workbench';
import { HostProvider, type Host } from '../../app/host';
import { viewRuntimeContext } from '../../app/plugins/viewContext';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { ToolCard } from '../../app/ToolCard';
import { C } from '../../app/ui';

const sessionId = 'video-view-card';
const through = 12;
const pos = (sequence: number) => ({
  kind: 'live' as const,
  sequence,
  fact: `fact-${sequence}`,
  itemIndex: 0,
});

const SAMPLE_PNG_DATA_URI =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';

const cloudTool: HistoryTool = {
  toolUseId: 'vv-cloud',
  call: {
    ancestorToolUseIds: [],
    origin: 'provider',
    presentation: 'maka.agent.Builtin@1/VideoView',
    position: pos(1),
    name: 'VideoView',
    title: { fallback: 'Inspect video · demo.mp4' },
    pending: false,
    dispatched: true,
  },
  result: {
    position: pos(2),
    settlement: 'returned',
    isError: false,
    image: false,
    images: 4,
  },
};

const localTool: HistoryTool = {
  toolUseId: 'vv-local',
  call: {
    ancestorToolUseIds: [],
    origin: 'provider',
    presentation: 'maka.agent.Builtin@1/VideoView',
    position: pos(3),
    name: 'VideoView',
    title: { fallback: 'Inspect video · clip.mov' },
    pending: false,
    dispatched: true,
  },
  result: {
    position: pos(4),
    settlement: 'returned',
    isError: false,
    image: false,
    images: 2,
  },
};

const sourcePayloads: Record<string, { tool: HistoryTool; text: string }> = {
  '1/arguments': {
    tool: cloudTool,
    text: JSON.stringify({ path: 'assets/demo.mp4', start: 2, end: 8, fps: 0.5, resolution: 360 }),
  },
  '2/result': {
    tool: cloudTool,
    text: JSON.stringify([
      {
        kind: 'text',
        text: JSON.stringify({
          file_name: 'demo.mp4',
          duration_seconds: 18,
          width: 1920,
          height: 1080,
          source_fps: 30,
          has_audio: true,
          window_seconds: [2, 8],
          frame_count: 4,
          frame_timestamps: [2, 4, 6, 8],
          audio_status: 'present',
          next_cursor: 'cursor-page-2',
          backend: 'codex_cloud',
        }),
      },
    ]),
  },
  '3/arguments': {
    tool: localTool,
    text: JSON.stringify({ path: 'clips/clip.mov' }),
  },
  '4/result': {
    tool: localTool,
    text: JSON.stringify([
      {
        kind: 'text',
        text: JSON.stringify({
          file_name: 'clip.mov',
          duration_seconds: 6,
          width: 1280,
          height: 720,
          source_fps: 24,
          has_audio: false,
          window_seconds: [0, 6],
          frame_count: 2,
          frame_timestamps: [0, 3],
          audio_status: 'no_audio_track',
          next_cursor: null,
          backend: 'local_ffmpeg',
        }),
      },
    ]),
  },
};

const host = {
  assetUri: () => SAMPLE_PNG_DATA_URI,
  query: async (
    endpoint: string,
    method: string,
    input: AgentHistorySourceRead,
  ): Promise<AgentHistorySourcePage> => {
    if (endpoint !== 'agent' || method !== 'source') {
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    }
    const target = input.source.kind === 'row' ? input.source.position : null;
    const seq = target?.kind === 'live' ? target.sequence : 0;
    const entry = sourcePayloads[`${seq}/${input.field}`];
    if (!entry || !target) {
      throw new Error(`Missing payload for ${seq}/${input.field}`);
    }
    return {
      kind: 'ready',
      through,
      source: {
        position: target,
        timestamp: null,
        role: input.field === 'arguments' ? 'tool_call' : 'tool_result',
        fields: [input.field],
        field: input.field,
        format: 'json',
        offset: 0,
        totalBytes: entry.text.length,
        text: entry.text,
        tool: entry.tool,
      },
    };
  },
} as unknown as Host;

const makeRow = (tool: HistoryTool, key: string): Row =>
  ({
    key,
    tool,
    metadataThrough: through,
  }) as unknown as Row;

mount(() => {
  installWorkbenchLocaleCatalog();
  const expanded = signal<Record<string, boolean>>({ 'vv-cloud': true, 'vv-local': false });
  const original = signal<Record<string, boolean>>({});
  const plugins = {
    renderer: () => undefined,
    presentation: () => undefined,
  } as unknown as UiRuntime;
  return (
    <HostProvider value={host}>
      <viewRuntimeContext.Provider value={plugins}>
        <View style={{ padding: 20, gap: 12, backgroundColor: C.bg, width: '100%' }}>
          <ToolCard
            row={() => makeRow(cloudTool, 'vv-cloud')}
            sessionId={sessionId}
            ownerKey={() => 'vv-cloud'}
            through={() => through}
            expanded={() => !!expanded()['vv-cloud']}
            original={() => !!original()['vv-cloud']}
            maxHeight={() => 500}
            expand={({ key, value }) => expanded.set({ ...expanded(), [key]: value })}
            showOriginal={({ key, value }) => original.set({ ...original(), [key]: value })}
            openLink={async () => {}}
            previewImage={() => {}}
            userScroll={() => {}}
          />
          <ToolCard
            row={() => makeRow(localTool, 'vv-local')}
            sessionId={sessionId}
            ownerKey={() => 'vv-local'}
            through={() => through}
            expanded={() => !!expanded()['vv-local']}
            original={() => !!original()['vv-local']}
            maxHeight={() => 500}
            expand={({ key, value }) => expanded.set({ ...expanded(), [key]: value })}
            showOriginal={({ key, value }) => original.set({ ...original(), [key]: value })}
            openLink={async () => {}}
            previewImage={() => {}}
            userScroll={() => {}}
          />
        </View>
      </viewRuntimeContext.Provider>
    </HostProvider>
  );
});
