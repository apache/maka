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

import { ComposerInput, type ComposerInputRef } from 'maka/host';
import { mount, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import type { ComposerEditor } from '../../app/ComposerEditor';
import {
  applyPolishedSpan,
  createPolishEpochTracker,
  dictateIntoDraft,
} from '../../app/composerDictation';

const INITIAL_DRAFT = 'Prefix ';
const RAW_DICTATION = '呃 请帮我测试 maka';
const POLISHED_DICTATION = '请帮我测试 Maka。';

mount(() => {
  const value = signal(INITIAL_DRAFT);
  const count = signal(0);
  const focused = signal(false);
  const selection = signal({ start: INITIAL_DRAFT.length, end: INITIAL_DRAFT.length });
  const status = signal('idle');
  let nativeNode: ComposerInputRef | null = null;
  const epochs = createPolishEpochTracker();
  let lastEpoch = 0;
  let lastRange = { start: INITIAL_DRAFT.length, end: INITIAL_DRAFT.length };
  let lastExpectedBefore = INITIAL_DRAFT;

  const editor = (): ComposerEditor => {
    if (!nativeNode) {
      throw new Error('ComposerInput not mounted');
    }
    const node = nativeNode;
    return {
      anchor: node.node,
      undoableReplace: true,
      focus: () => node.focus(),
      blur: () => node.blur(),
      composing: () => false,
      replaceRange: (request) => node.replaceRange(request),
      bindKey: () => () => {},
    };
  };

  return (
    <View style={{ flex: 1 }}>
      <Button accessibilityLabel="Focus editor" onPress={() => nativeNode?.focus()}>
        <Text>Focus editor</Text>
      </Button>
      <Button
        accessibilityLabel="Insert raw dictation"
        onPress={() => {
          void (async () => {
            lastExpectedBefore = value();
            lastRange = { start: value().length, end: value().length };
            const failed = await dictateIntoDraft(
              editor(),
              lastExpectedBefore,
              lastRange,
              async () => RAW_DICTATION,
              () => true,
            );
            lastEpoch = epochs.bump('composer');
            status.set(failed ? 'raw-failed' : 'raw-inserted');
          })();
        }}
      >
        <Text>Insert raw dictation</Text>
      </Button>
      <Button
        accessibilityLabel="Apply polished span"
        onPress={() => {
          void (async () => {
            const epoch = lastEpoch;
            const ok = await applyPolishedSpan(
              editor(),
              lastExpectedBefore,
              lastRange,
              RAW_DICTATION,
              POLISHED_DICTATION,
              () => epochs.isCurrent('composer', epoch),
            );
            status.set(ok ? 'polish-applied' : 'polish-skipped');
          })();
        }}
      >
        <Text>Apply polished span</Text>
      </Button>
      <Button
        accessibilityLabel="Bump polish epoch"
        onPress={() => {
          epochs.bump('composer');
          status.set('epoch-bumped');
        }}
      >
        <Text>Bump polish epoch</Text>
      </Button>
      <ComposerInput
        ref={(node) => {
          nativeNode = node;
        }}
        testID="dictation-undo-input"
        accessibilityLabel="Dictation undo input"
        value={value()}
        valueCount={count()}
        sourceOffset={0}
        linkColor="#ffffff"
        style={{ height: 80 }}
        onFocus={() => focused.set(true)}
        onChange={(event) => {
          value.set(event.value);
          count.set(event.count);
          selection.set({ start: event.value.length, end: event.value.length });
        }}
      />
      <Text>{focused() ? 'Editor focused' : 'Editor unfocused'}</Text>
      <Text>{'Status: ' + status()}</Text>
      <Text>{'Draft: ' + value()}</Text>
    </View>
  );
});
