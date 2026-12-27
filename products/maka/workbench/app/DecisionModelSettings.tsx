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

import { inputAction } from 'nsh';
import type { DecisionsProtocol } from '../../../../packages/plugin-sdk/src/generated/runtime';
import {
  DECISION_PROTOCOL_PRESETS,
  decisionProtocolPreset,
  type DecisionModelSettingsOwner,
} from './decisionModelSettingsState';
import { displayText, tr } from './locale';
import { SettingsAnchor } from './SettingsAnchor';
import { SettingsSkeleton } from './Loading';
import {
  SettingsBody,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
} from './SettingsPage';

export function DecisionModelSection({ owner }: { owner: DecisionModelSettingsOwner }) {
  const saved = () => owner.snapshot();
  const description = () => {
    const snap = saved();
    if (!snap || !snap.settings.enabled) {
      return tr('Used for permission checks and quick automatic decisions.');
    }
    const preset = decisionProtocolPreset(snap.settings.protocol);
    return snap.settings.model ? `${preset.label} · ${snap.settings.model}` : preset.label;
  };
  const status = () => {
    const snap = saved();
    if (!snap || !snap.settings.enabled) return tr('Off');
    if (!snap.configured) return tr('API key required');
    return tr('On');
  };
  return (
    <If when={owner.supported()}>
      <SettingsAnchor
        id="decision-model"
        includes={['recommend-tools', 'recommend-skills', 'computer-risk', 'dynamic-effort']}
      >
        <SettingsSection>
          <SettingsRow
            label={tr('Decision model')}
            description={description()}
            status={status()}
            opens
            disabled={owner.disabled()}
            onPress={() => owner.open()}
          />
          <If when={owner.ready()}>
            <SettingsAnchor id="recommend-tools">
              <SettingsSwitch
                label={tr('Recommend tools')}
                checked={owner.policy().recommendTools}
                disabled={owner.disabled()}
                onPress={() => void owner.toggleFeature('recommendTools')}
              />
            </SettingsAnchor>
            <SettingsAnchor id="recommend-skills">
              <SettingsSwitch
                label={tr('Recommend skills')}
                checked={owner.policy().recommendSkills}
                disabled={owner.disabled()}
                onPress={() => void owner.toggleFeature('recommendSkills')}
              />
            </SettingsAnchor>
            <SettingsAnchor id="computer-risk">
              <SettingsSwitch
                label={displayText({
                  fallback: 'Check desktop and browser actions',
                  translations: {
                    'zh-CN': '评估桌面和浏览器操作风险',
                    'zh-TW': '評估桌面和瀏覽器操作風險',
                  },
                })}
                description={displayText({
                  fallback:
                    'Sends the action type and control description to the decision model. Screenshots, typed text and clipboard contents stay private.',
                  translations: {
                    'zh-CN':
                      '向决策模型发送操作类型和控件描述。不会发送截图、输入正文或剪贴板内容。',
                    'zh-TW':
                      '向決策模型傳送操作類型和控制項描述。不會傳送截圖、輸入文字或剪貼簿內容。',
                  },
                })}
                checked={owner.policy().computerRisk}
                disabled={owner.disabled()}
                onPress={() => void owner.toggleFeature('computerRisk')}
              />
            </SettingsAnchor>
            <SettingsAnchor id="dynamic-effort">
              <SettingsSwitch
                label={displayText({
                  fallback: 'Adaptive reasoning effort',
                  translations: {
                    'zh-CN': '动态调整思考深度',
                    'zh-TW': '動態調整思考深度',
                  },
                })}
                description={displayText({
                  fallback:
                    'Dynamically adjusts reasoning depth per turn while keeping the prompt cache intact. Automatically escalates on failures or multi-step recovery.',
                  translations: {
                    'zh-CN':
                      '在保持 Prompt 缓存命中的前提下，按每轮任务复杂度动态调整思考深度；遇到失败或复杂恢复时自动升档。',
                    'zh-TW':
                      '在維持 Prompt 快取命中的前提下，依每輪任務複雜度動態調整思考深度；遇到失敗或複雜恢復時自動升檔。',
                  },
                })}
                checked={owner.policy().dynamicEffort}
                disabled={owner.disabled()}
                onPress={() => void owner.toggleFeature('dynamicEffort')}
              />
            </SettingsAnchor>
          </If>
        </SettingsSection>
      </SettingsAnchor>
    </If>
  );
}

export function DecisionModelEditor({ owner }: { owner: DecisionModelSettingsOwner }) {
  return (
    <>
      <If
        when={owner.draft() && owner.snapshot()}
        else={
          <SettingsBody>
            <If
              when={owner.loading()}
              else={
                <SettingsProblem
                  message={
                    owner.supported()
                      ? undefined
                      : tr('Decision model is unavailable on this Host.')
                  }
                  retry={owner.supported() ? () => void owner.load() : undefined}
                />
              }
            >
              <SettingsSkeleton
                padded={false}
                rows={3}
                label={tr('Loading decision model settings…')}
              />
            </If>
          </SettingsBody>
        }
      >
        <DecisionModelForm owner={owner} />
      </If>
      <If when={owner.discarding.asking()}>
        <SettingsDiscard
          name={tr('Decision model')}
          onDiscard={owner.discarding.discard}
          onKeep={owner.discarding.keep}
        />
      </If>
    </>
  );
}

function DecisionModelForm({ owner }: { owner: DecisionModelSettingsOwner }) {
  const value = () => owner.draft()!;
  const saved = () => owner.snapshot()!;
  const disabled = () => owner.disabled();
  const preset = () => decisionProtocolPreset(value().protocol);
  return (
    <SettingsBody
      footerShown={owner.dirty()}
      footer={
        <SettingsFormFooter
          section={tr('Decision model')}
          discard={owner.discard}
          saveLabel={tr('Save decision model')}
          save={owner.save}
          canSave={!disabled()}
          busy={disabled()}
        />
      }
    >
      <SettingsSection note={tr('Used for permission checks and quick automatic decisions.')}>
        <SettingsSwitch
          label={tr('Enable decision model')}
          checked={value().enabled}
          disabled={disabled()}
          onPress={() => owner.edit('enabled', !value().enabled)}
        />
        <SettingsSelect
          label={tr('Protocol')}
          value={value().protocol}
          disabled={disabled()}
          choices={DECISION_PROTOCOL_PRESETS.map((item) => ({
            value: item.protocol,
            title: item.label,
          }))}
          change={(protocol) => owner.selectProtocol(protocol as DecisionsProtocol)}
        />
        <SettingsInput
          label={tr('Base URL')}
          value={value().url}
          disabled={disabled()}
          placeholder={preset().defaultUrl}
          change={(url) => owner.edit('url', url)}
        />
        <SettingsInput
          label={tr('Model')}
          value={value().model}
          disabled={disabled()}
          placeholder={preset().defaultModel}
          change={(model) => owner.edit('model', model)}
        />
        <SettingsInput
          label={tr('Timeout (ms)')}
          value={owner.timeoutText()}
          disabled={disabled()}
          placeholder="8000"
          change={(next) => {
            if (!disabled()) owner.timeoutText.set(next);
          }}
        />
      </SettingsSection>
      <SettingsSection title={tr('API key')}>
        <SettingsInput
          label={tr('API key')}
          value={owner.apiKey()}
          masked
          disabled={disabled()}
          placeholder={saved().apiKeyConfigured ? tr('Stored API key') : undefined}
          change={(next) => {
            if (!disabled()) owner.apiKey.set(next);
          }}
        />
        <SettingsRow
          label={tr('Get API key')}
          description={preset().apiKeyUrl}
          opens
          disabled={disabled()}
          onPress={() => owner.openApiKeyPage()}
        />
        <If when={saved().apiKeyConfigured}>
          <SettingsRow
            label={tr('Remove API key')}
            tone="danger"
            disabled={disabled() || owner.dirty()}
            onPress={inputAction(() => void owner.removeApiKey(), 'remove-decision-api-key')}
          />
        </If>
      </SettingsSection>
    </SettingsBody>
  );
}
