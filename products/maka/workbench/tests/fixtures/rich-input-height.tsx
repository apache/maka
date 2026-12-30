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

import { mount, signal, Text, View } from 'nsh';
import { Button } from 'nsh/base';
import { RichInput } from '../../app/RichInput';

const SINGLE_LINE =
  'Follow [#Engineering Guidelines](maka://session/s_guide) and @AGENTS.md for this PR';
const MULTI_LINE =
  'Line one with [#Engineering Guidelines](maka://session/s_guide)\nLine two with @AGENTS.md\nLine three';

mount(() => {
  const value = signal(SINGLE_LINE);
  const opened = signal('');
  return (
    <View style={{ width: '100%', padding: 16, gap: 12 }}>
      <View testID="fixed-shell" style={{ width: 460 }}>
        <RichInput
          testID="fixed-input"
          accessibilityLabel="Fixed width skill input"
          value={value()}
          readonly={false}
          autoFocus={false}
          placeholder=""
          style={{ width: '100%', minWidth: 0, flexShrink: 0 }}
        />
      </View>
      <View testID="fluid-shell" style={{ width: '100%' }}>
        <RichInput
          testID="fluid-input"
          accessibilityLabel="Fluid width skill input"
          value={SINGLE_LINE}
          readonly
          autoFocus={false}
          placeholder=""
          style={{ width: '100%', minWidth: 0, flexShrink: 0 }}
        />
      </View>
      <RichInput
        accessibilityLabel="Message references"
        sourceId="message"
        value={`/skill:build [@Local](maka://session/one) [#Remote](maka://root/${'a'.repeat(64)}/session/two)`}
        readonly
        autoFocus={false}
        placeholder=""
        onOpenSessionReference={({ rootId, sessionId }) =>
          opened.set(`${rootId ?? 'here'}/${sessionId}`)
        }
      />
      <Text>{opened()}</Text>
      <Button accessibilityLabel="Set multiline" onPress={() => value.set(MULTI_LINE)}>
        <Text>Set multiline</Text>
      </Button>
      <Button accessibilityLabel="Set single line" onPress={() => value.set(SINGLE_LINE)}>
        <Text>Set single line</Text>
      </Button>
    </View>
  );
});
