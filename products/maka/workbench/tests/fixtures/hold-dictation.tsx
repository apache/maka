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

import { host } from 'maka/host';
import { mount, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import { dictationPreferences } from '../../app/dictationPreferences';
import { Toaster } from '../../app/Feedback';
import { HoldDictationOverlay, holdDictation } from '../../app/holdDictation';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { RichInput } from '../../app/RichInput';
import { WorkbenchInput } from '../../app/WorkbenchInput';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const ready = signal(false);
  const richDraft = signal('Hello world');
  const plainDraft = signal('Plain text');
  const secretDraft = signal('sk-secret-123');
  const richSel = signal({ start: 0, end: 0 });
  const richFocused = signal(false);

  const mode = host.dictationStoragePrefix();
  const initialHold = !mode.startsWith('optout-');

  void (async () => {
    await dictationPreferences.initialize();
    await dictationPreferences.saveLocal('enabled', 'true');
    await dictationPreferences.saveLocal('holdToDictate', String(initialHold));
    await dictationPreferences.refresh({ force: true });
    ready.set(true);
  })();

  return (
    <View style={{ flex: 1, padding: 16, gap: 12 }}>
      <Text>{ready() ? 'fixture-ready' : 'fixture-loading'}</Text>
      <Text>{'hold-phase:' + holdDictation.overlayPhase()}</Text>
      <Text>{'rich-draft:' + richDraft()}</Text>
      <Text>{'rich-sel:' + richSel().start + ':' + richSel().end}</Text>
      <Text>{'rich-focused:' + String(richFocused())}</Text>
      <Text>{'plain-draft:' + plainDraft()}</Text>
      <Text>{'secret-draft:' + secretDraft()}</Text>

      <RichInput
        testID="rich-target"
        accessibilityLabel="Rich draft"
        value={richDraft()}
        readonly={false}
        autoFocus={mode.startsWith('rich-')}
        placeholder=""
        style={{ width: 360, height: 48 }}
        onFocus={() => richFocused.set(true)}
        onBlur={() => richFocused.set(false)}
        onChange={({ value }) => richDraft.set(value)}
        onSelectionChange={(sel) => richSel.set(sel)}
      />

      <WorkbenchInput
        testID="plain-target"
        accessibilityLabel="Plain input"
        value={plainDraft()}
        onChange={({ value }) => plainDraft.set(value)}
        style={{ width: 360, height: 32 }}
      />

      <WorkbenchInput
        testID="secret-target"
        accessibilityLabel="Revealed secret input"
        value={secretDraft()}
        masked={false}
        holdToDictate={false}
        onChange={({ value }) => secretDraft.set(value)}
        style={{ width: 360, height: 32 }}
      />

      <Button
        accessibilityLabel="Edit rich draft externally"
        onPress={() => richDraft.set('Hello Xworld')}
      >
        <Text>Edit rich draft</Text>
      </Button>

      <Button
        accessibilityLabel="Edit plain draft externally"
        onPress={() => plainDraft.set('Plain edited')}
      >
        <Text>Edit plain draft</Text>
      </Button>

      <HoldDictationOverlay windowId="main" />
      <Toaster />
    </View>
  );
}

mount(() => <Fixture />);
