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

import * as sdk from '../../../packages/plugin-sdk/src/index.js';
import { localizePackage, localizedTitle, native, one } from '../../shared/package.js';

export default localizePackage({
  schemaVersion: 1,
  id: 'maka.notes',
  displayName: 'Notes',
  icon: 'note',
  description:
    'Agent-native live documents with rich media, interactive blocks, and workspace Markdown unification.',
  application: {
    host: native(sdk.nativeImplementations.notes),
    ui: {
      module: 'ui/index.js',
      configuration: {
        type: 'object',
        properties: {},
        required: [],
        additionalProperties: false,
      },
      imports: {
        agent: one(sdk.contracts.agent),
        notes: one(sdk.contracts.notes),
      },
      contributions: {
        notes: {
          kind: 'stage',
          title: localizedTitle('Notes'),
          icon: 'note',
          shortcut: 'shift+mod+n',
          order: 15,
          singleton: false,
          launchpad: true,
          schemes: ['note'],
          extensions: ['.md', '.markdown'],
        },
        'open-notes': {
          kind: 'command',
          title: localizedTitle('Notes'),
          description: localizedTitle('Open live notes in the right stage'),
        },
        storage: {
          kind: 'view',
          contract: 'maka.storage.plugin',
        },
        'note-list': {
          kind: 'tool_renderer',
          presentation: 'maka.notes.Notes@1/list',
          title: localizedTitle('List notes'),
          icon: 'note',
        },
        'note-search': {
          kind: 'tool_renderer',
          presentation: 'maka.notes.Notes@1/search',
          title: localizedTitle('List notes'),
          icon: 'search',
        },
        'note-read': {
          kind: 'tool_renderer',
          presentation: 'maka.notes.Notes@1/read',
          title: localizedTitle('Read note'),
          icon: 'note',
        },
        'note-write': {
          kind: 'tool_renderer',
          presentation: 'maka.notes.Notes@1/write',
          title: localizedTitle('Write note'),
          icon: 'note',
        },
        'note-patch': {
          kind: 'tool_renderer',
          presentation: 'maka.notes.Notes@1/applyPatch',
          title: localizedTitle('Write note'),
          icon: 'note',
        },
      },
    },
  },
});
