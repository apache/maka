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

import { Switch } from '@maka-agent/ui';
import { mount, signal, Text, View } from 'nsh';
import { SettingSwitch, SettingSwitchControl } from '../app/screens/settings/SettingsForm';
import { InsetGroup } from '../app/ui';
import { ReplyMarkdown } from '../app/screens/chats/ChatQuotes';
import { createSpecSessions } from '../app/spec/SpecView';
import { installTheme } from '../app/theme/tokens';

const selectSpec = [
  '{"op":"add","path":"/root","value":"card"}',
  '{"op":"add","path":"/state/choice","value":"alpha"}',
  '{"op":"add","path":"/elements/card","value":{"type":"Card","children":["picker","current"]}}',
  '{"op":"add","path":"/elements/picker","value":{"type":"Select","props":{"label":"Mode","value":{"$bindState":"/choice"},"options":[{"value":"alpha","label":"Alpha"},{"value":"blocked","label":"Blocked Option","disabled":true},{"value":"beta","label":"Beta"}]}}}',
  '{"op":"add","path":"/elements/current","value":{"type":"Text","props":{"text":{"$state":"/choice"}}}}',
];

installTheme();
mount(() => {
  const sessions = createSpecSessions();
  const checked = signal(false);
  const measuredChecked = signal(false);
  const thumbX = signal('thumbX:-1');
  return (
    <View style={{ padding: 16, gap: 16 }}>
      <ReplyMarkdown
        sessions={sessions}
        part="select-test"
        body={'~~~spec\n' + selectSpec.join('\n') + '\n~~~'}
        onLink={() => {}}
      />
      <SettingSwitchControl
        accessibilityLabel="Notifications"
        checked={checked()}
        onChange={(next) => checked.set(next)}
      />
      <Text>{checked() ? 'Switch: on' : 'Switch: off'}</Text>
      <InsetGroup>
        <SettingSwitch title="Disabled setting" checked={false} disabled change={() => {}} />
      </InsetGroup>
      <Switch
        accessibilityLabel="Measured switch"
        size="touch"
        checked={measuredChecked()}
        onChange={(next) => measuredChecked.set(next)}
        thumb={
          <View
            testID="android-thumb-marker"
            style={{ width: 22, height: 22 }}
            onPress={(e) => thumbX.set(`thumbX:${Math.round(e.pagePosition.x)}`)}
          />
        }
      />
      <Text>{measuredChecked() ? 'Measured: on' : 'Measured: off'}</Text>
      <Text testID="android-thumb-x">{thumbX()}</Text>
      <Switch
        accessibilityLabel="Measured disabled switch"
        size="touch"
        checked={false}
        disabled
        onChange={() => {}}
        thumb={<View testID="disabled-thumb-marker" style={{ width: 22, height: 22 }} />}
      />
    </View>
  );
});
