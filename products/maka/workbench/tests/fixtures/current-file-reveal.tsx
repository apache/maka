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

import type { CapturedFile } from 'maka/host';
import { cleanup, mount, signal, Text, View } from 'nsh';
import { createCurrentFile, CurrentFile, type CurrentFileModel } from '../../app/CurrentFile';
import type { Host } from '../../app/host';
import { toast } from '../../app/toastStore';

mount(() => {
  const local = signal(true);
  const status = signal('');
  const state = signal<ReturnType<CurrentFileModel['state']>>({ kind: 'binary', bytes: 32 });
  const states: ReturnType<CurrentFileModel['state']>[] = [
    {
      kind: 'image',
      uri: 'data:image/png;base64,',
      mimeType: 'image/png',
      bytes: 0,
      digest: 'image',
      version: '1',
    },
    { kind: 'changed' },
    { kind: 'loading', previous: { kind: 'changed' } },
    { kind: 'error', message: 'Read failed', previous: { kind: 'changed' } },
    { kind: 'absent' },
    { kind: 'unsupported', fileKind: 'symlink' },
  ];
  let step = 0;
  const target = {
    sessionId: 'original',
    path: { bytesBase64: 'YS53YXY=' },
    parent: null,
    title: 'display only',
  };
  const make = (localFolderPicker: boolean) => {
    const host = {
      localFolderPicker,
      async revealWorkspaceFile(sessionId, path) {
        if (state().kind !== 'binary') throw new Error('agent_reveal_missing');
        status.set(sessionId + ':' + ('bytesBase64' in path ? path.bytesBase64 : path.absolute));
        state.set({ kind: 'unsupported', fileKind: 'directory' });
      },
    } satisfies Pick<Host, 'localFolderPicker' | 'revealWorkspaceFile'>;
    return { ...createCurrentFile(host as Host, target), state };
  };
  const localModel = make(true);
  const remoteModel = make(false);
  cleanup(toast.subscribe(() => status.set(toast.snapshot().at(-1)?.message ?? '')));
  return (
    <View style={{ flex: 1 }}>
      <Text>{status()}</Text>
      <View
        testID="next"
        onPress={() => {
          const next = states[step++];
          state.set(next);
          status.set('state:' + next.kind);
        }}
      >
        <Text>Next state</Text>
      </View>
      <View
        testID="code"
        onPress={() =>
          state.set({
            kind: 'text',
            bytes: 1,
            rows: { originalText: () => 'x' } as CapturedFile,
            digest: 'fixture',
            version: '1',
          })
        }
      >
        <Text>Show code</Text>
      </View>
      <View testID="remote" onPress={() => local.set(false)}>
        <Text>Switch host</Text>
      </View>
      <If when={local()} else={<CurrentFile model={remoteModel} openImageViewer={() => {}} />}>
        <CurrentFile model={localModel} openImageViewer={() => {}} />
      </If>
    </View>
  );
});
