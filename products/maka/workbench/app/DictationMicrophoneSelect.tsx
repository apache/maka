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
import { platform, signal } from 'nsh';
import { dictationPreferences } from './dictationPreferences';
import { tr } from './locale';
import { SettingsAnchor } from './SettingsAnchor';
import { SettingsSelect } from './SettingsPage';

export function DictationMicrophoneSelect() {
  if (platform.os !== 'macos' || platform.idiom === 'terminal') return null;
  void dictationPreferences.initialize();
  const microphones = () => host.dictationMicrophones() as { id: string; name: string }[];
  const devices = signal(microphones());
  const choices = () => {
    const selected = dictationPreferences.microphone();
    return [
      { value: '', title: tr('Follow system input') },
      ...devices().map(({ id, name }) => ({ value: id, title: name })),
      ...(selected && !devices().some((device) => device.id === selected)
        ? [{ value: selected, title: tr('Selected microphone (disconnected)'), disabled: true }]
        : []),
    ];
  };
  return (
    <SettingsAnchor id="microphone">
      <SettingsSelect
        label={tr('Microphone')}
        value={dictationPreferences.microphone()}
        choices={choices()}
        disabled={dictationPreferences.busy()}
        onOpen={() => devices.set(microphones())}
        change={(value) => void dictationPreferences.save('microphone', value)}
      />
    </SettingsAnchor>
  );
}
