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

import { cleanup, signal, View } from 'nsh';
import { tr } from '../../../workbench/app/locale';
import {
  SettingsBody,
  SettingsButton,
  SettingsFormFooter,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsTextArea,
} from '../../../workbench/app/SettingsPage';
import { toast } from '../../../workbench/app/toastStore';
import { ApiError } from '../lib/api';
import { webHostRuntime } from '../webHost';

export function ConfigView() {
  const revision = signal(0);
  const savedText = signal('{}');
  const draftText = signal('{}');
  const loading = signal(false);
  const busy = signal(false);
  const error = signal('');
  // Non-null when a 409 conflict occurred; forces an explicit user decision
  // (Load server copy OR explicit Overwrite against the server's latest revision).
  const conflictRevision = signal<number | null>(null);

  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const load = async (replaceDraft = true) => {
    const api = webHostRuntime.apiClient();
    if (!api) return;
    loading.set(true);
    error.set('');
    try {
      const snap = await api.latestConfig();
      if (!alive) return;
      const rev = snap?.revision ?? 0;
      const formatted = JSON.stringify(snap?.config ?? {}, null, 2);
      revision.set(rev);
      savedText.set(formatted);
      if (replaceDraft) {
        draftText.set(formatted);
        conflictRevision.set(null);
      }
    } catch (cause) {
      if (alive) error.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (alive) loading.set(false);
    }
  };

  void load(true);

  const jsonValidationError = (): string => {
    try {
      const parsed = JSON.parse(draftText());
      if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
        return tr('Invalid JSON');
      }
      return '';
    } catch {
      return tr('Invalid JSON');
    }
  };

  const dirty = () => draftText() !== savedText() || conflictRevision() !== null;

  const publish = async (expectedRev: number) => {
    const api = webHostRuntime.apiClient();
    if (!api || busy()) return;
    const submittedText = draftText();
    let parsed: unknown;
    try {
      parsed = JSON.parse(submittedText);
      if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
        error.set(tr('Invalid JSON'));
        return;
      }
    } catch {
      error.set(tr('Invalid JSON'));
      return;
    }

    busy.set(true);
    error.set('');
    try {
      const result = await api.publishConfig(expectedRev, parsed);
      if (!alive) return;
      const canonical = JSON.stringify(parsed, null, 2);
      revision.set(result.revision);
      savedText.set(canonical);
      conflictRevision.set(null);
      // Preserve any edits typed while publish was in flight.
      if (draftText() === submittedText) {
        draftText.set(canonical);
      }
      toast.show({
        id: 'web.config.published',
        tone: 'info',
        message: tr('Config published.'),
      });
    } catch (cause) {
      if (!alive) return;
      if (cause instanceof ApiError && cause.status === 409) {
        const latestRev = cause.actualRevision ?? revision() + 1;
        conflictRevision.set(latestRev);
        error.set(
          tr('Config changed on server (revision {rev}). Reload to merge.', { rev: latestRev }),
        );
      } else {
        error.set(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (alive) busy.set(false);
    }
  };

  const canSaveOrdinary = () =>
    !busy() &&
    !loading() &&
    conflictRevision() === null &&
    draftText() !== savedText() &&
    !jsonValidationError();

  return (
    <SettingsBody
      accessibilityLabel={tr('Shared config')}
      footerShown={dirty()}
      footer={
        <SettingsFormFooter
          section={tr('Shared config')}
          saveLabel={busy() ? tr('Publishing…') : tr('Publish')}
          canSave={canSaveOrdinary()}
          busy={busy()}
          discard={() => {
            draftText.set(savedText());
            conflictRevision.set(null);
            error.set('');
          }}
          save={() => void publish(revision())}
          extra={
            <If when={conflictRevision() !== null}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <SettingsButton
                  label={tr('Load server copy')}
                  disabled={busy() || loading()}
                  onPress={() => void load(true)}
                />
                <SettingsButton
                  label={tr('Publish as rev {rev}', {
                    rev: (conflictRevision() ?? revision()) + 1,
                  })}
                  tone="danger"
                  disabled={busy() || Boolean(jsonValidationError())}
                  onPress={() => void publish(conflictRevision() ?? revision())}
                />
              </View>
            </If>
          }
        />
      }
    >
      <If when={Boolean(error())}>
        <SettingsProblem
          message={error()}
          retry={conflictRevision() !== null ? () => void load(true) : undefined}
        />
      </If>

      <SettingsSection
        title={tr('Shared config')}
        titleTag={tr('Revision {rev}', { rev: revision() })}
      >
        <If when={loading()}>
          <SettingsRow label={tr('Loading…')} tone="muted" />
        </If>
        <SettingsTextArea
          label={tr('Shared config')}
          value={draftText()}
          lines={18}
          monospace
          disabled={loading()}
          error={jsonValidationError() || undefined}
          change={(next) => {
            draftText.set(next);
            if (error() && conflictRevision() === null) error.set('');
          }}
        />
      </SettingsSection>
    </SettingsBody>
  );
}
