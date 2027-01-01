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

import { effect, signal, untracked } from 'nsh';
import { SUPPORTED_LOCALES } from '../../../../../../packages/plugin-sdk/src/index.js';
import { formatCount, tr } from '../../locale';
import { InsetGroup, GroupRow } from '../../ui';
import {
  type PreferencesUpdate,
  readGeneral,
  saveInstructions,
  savePreference,
} from '../../state/settings/general';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import type { SettingsPreferencesMutation } from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { isHostConnected } from '../../state/hostPool';
import type { PromptTemplatesTarget } from './PromptTemplatesSettingsScreen';
import { DictationSetting } from './DictationSetting';
import {
  SettingChoice,
  SettingField,
  SettingsForm,
  SettingSwitch,
  type SettingsPageProps,
} from './SettingsForm';

export function GeneralSettingsScreen(
  props: SettingsPageProps & { openTemplates: (target: PromptTemplatesTarget) => void },
) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const data = signal<(Awaited<ReturnType<typeof readGeneral>> & { generation: number }) | null>(
    null,
  );
  const instructions = signal('');
  const draft = signal<{ revision: number; text: string; useDefault: boolean } | null>(null);
  const preferences = () => data()!.preferences;
  const prompt = () =>
    draft() ?? {
      revision: preferences().revision,
      text: preferences().compactionPrompt,
      useDefault: preferences().compactionPrompt === preferences().defaultCompactionPrompt,
    };
  const load = async () => {
    const generation = work.writeGeneration();
    if (generation === undefined) return;
    const next = await readGeneral(rpc);
    if (!work.canWrite()) return;
    data.set({ ...next, generation });
    instructions.set(next.instructions.kind === 'available' ? next.instructions.content : '');
    draft.set(null);
  };
  const reload = () => void work.run(load);
  effect(() => {
    if (
      !data() &&
      props.active?.() !== false &&
      isHostConnected(props.rootId) &&
      !work.busy() &&
      !work.error()
    )
      untracked(reload);
  });
  const basis = () => data()?.instructions;
  const customPromptChanged = (basis = preferences()) =>
    prompt().useDefault
      ? basis.compactionPrompt !== basis.defaultCompactionPrompt
      : prompt().text !== basis.compactionPrompt;
  const updatePreferences = ({
    preferences: next,
    generation,
    committedFrom,
  }: PreferencesUpdate) => {
    const edit = draft();
    if (edit) {
      if (!customPromptChanged() || !customPromptChanged(next)) draft.set(null);
      // Only our own successful write from this draft's basis can advance it.
      else if (edit.revision === committedFrom) draft.set({ ...edit, revision: next.revision });
    }
    data.update((prev) => ({ ...prev!, preferences: next, generation }));
  };
  const dirty = () => {
    const doc = basis();
    return (
      !!data() &&
      ((doc?.kind === 'available' && doc.content !== instructions()) || customPromptChanged())
    );
  };
  const change = (mutation: SettingsPreferencesMutation) =>
    work.run(async () => {
      const next = await savePreference(rpc, preferences().revision, mutation);
      const generation = work.writeGeneration();
      if (generation !== undefined) updatePreferences({ ...next, generation });
    });
  const save = () =>
    void work.run(async () => {
      const doc = basis();
      if (doc?.kind === 'available' && doc.content !== instructions()) {
        await saveInstructions(rpc, doc, instructions());
        const updated = await rpc.query('agent', 'globalInstructions', {});
        data.update((prev) => ({ ...prev!, instructions: updated }));
      }
      if (work.canWrite() && customPromptChanged()) {
        const next = await savePreference(rpc, prompt().revision, {
          kind: 'compaction_prompt',
          prompt: prompt().useDefault ? null : prompt().text.trim() || null,
        });
        const generation = work.writeGeneration();
        if (generation === undefined) return;
        draft.set(null);
        updatePreferences({ ...next, generation });
      }
    });

  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={props.backLabel}
      title={tr('General')}
      work={work}
      ready={!!data()}
      reload={reload}
      dirty={dirty()}
      save={save}
    >
      <InsetGroup>
        <SettingChoice
          title={tr('Assistant language')}
          divider
          value={preferences().language ?? 'auto'}
          options={[
            { id: 'auto', label: tr('System') },
            ...SUPPORTED_LOCALES.map(({ tag, autonym }) => ({ id: tag, label: autonym })),
          ]}
          disabled={work.busy()}
          change={(preference) => void change({ kind: 'language', preference })}
        />
        <SettingChoice
          title={tr('Default sandbox mode')}
          divider
          value={preferences().defaultSandboxMode}
          options={[
            { id: 'read-only', label: tr('Read-only') },
            { id: 'workspace-write', label: tr('Workspace write') },
            { id: 'danger-full-access', label: tr('Full access') },
          ]}
          disabled={work.busy()}
          change={(mode) => void change({ kind: 'default_sandbox', mode })}
        />
        <SettingSwitch
          title={tr('Automatic terminal titles')}
          checked={preferences().shell.titles}
          disabled={work.busy()}
          divider
          change={(titles) =>
            void change({ kind: 'shell', value: { ...preferences().shell, titles } })
          }
        />
        <SettingSwitch
          title={tr('Message predictions')}
          checked={preferences().predictions.enabled}
          disabled={work.busy()}
          change={(enabled) =>
            void change({
              kind: 'message_predictions',
              settings: { ...preferences().predictions, enabled },
            })
          }
        />
      </InsetGroup>
      <InsetGroup>
        <GroupRow
          title={tr('Prompt templates')}
          value={formatCount(preferences().promptTemplates.length)}
          disabled={work.busy()}
          chevron
          onPress={() =>
            props.openTemplates({
              snapshot: () => data()!,
              update: updatePreferences,
            })
          }
        />
      </InsetGroup>
      <DictationSetting rootId={props.rootId} active={props.active} />
      <InsetGroup>
        <SettingSwitch
          title={tr('Workspace instructions')}
          checked={preferences().workspaceInstructions}
          disabled={work.busy()}
          divider
          change={(enabled) => void change({ kind: 'workspace_instructions', enabled })}
        />
        <If
          when={basis()?.kind === 'available'}
          else={<GroupRow title={tr('Source unavailable')} />}
        >
          <SettingField
            label="AGENTS.md"
            multiline
            value={instructions()}
            edit={instructions.set}
            disabled={work.busy()}
          />
        </If>
      </InsetGroup>
      <InsetGroup header={tr('Compaction prompt')}>
        <SettingSwitch
          title={tr('Use Host default')}
          checked={prompt().useDefault}
          disabled={work.busy()}
          divider={!prompt().useDefault}
          change={(useDefault) => draft.set({ ...prompt(), useDefault })}
        />
        <If when={!prompt().useDefault}>
          <SettingField
            label={tr('Compaction prompt')}
            prose
            multiline
            value={prompt().text}
            edit={(text) => draft.set({ ...prompt(), text })}
            disabled={work.busy()}
          />
        </If>
      </InsetGroup>
    </SettingsForm>
  );
}
