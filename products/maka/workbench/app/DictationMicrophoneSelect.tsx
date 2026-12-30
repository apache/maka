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
import { signal } from 'nsh';
import { dictationPreferences, supportsDictation } from './dictationPreferences';
import { tr } from './locale';
import { SettingsAnchor } from './SettingsAnchor';
import { SettingsSelect } from './SettingsPage';

type MicrophoneDevice = { id: string; name: string };

export function DictationMicrophoneSelect() {
  if (!supportsDictation()) return null;
  void dictationPreferences.initialize();
  const devices = signal<MicrophoneDevice[]>([]);
  const loaded = signal(false);
  let refreshEpoch = 0;
  const refresh = () => {
    const epoch = ++refreshEpoch;
    void Promise.resolve(host.dictationMicrophones())
      .then((list) => {
        if (epoch !== refreshEpoch) return;
        devices.set(Array.isArray(list) ? (list as MicrophoneDevice[]) : []);
        loaded.set(true);
      })
      .catch(() => {
        if (epoch !== refreshEpoch) return;
        loaded.set(true);
      });
  };
  refresh();
  const choices = () => {
    const selected = dictationPreferences.microphone();
    return [
      { value: '', title: tr('Follow system input') },
      ...devices().map(({ id, name }) => ({ value: id, title: name })),
      ...(selected && loaded() && !devices().some((device) => device.id === selected)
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
        onOpen={refresh}
        change={(value) => void dictationPreferences.saveLocal('microphone', value)}
      />
    </SettingsAnchor>
  );
}
