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

import type { JSX, Signal } from 'nsh';
import { DestructiveActionPattern } from '@maka-agent/ui';
import { SettingsAnchor } from '../../../products/maka/workbench/app/SettingsAnchor';
import {
  SettingsBody,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
} from '../../../products/maka/workbench/app/SettingsPage';
import { tr } from '../../../products/maka/workbench/app/locale';
import { errorText, renderText } from '../../../products/maka/workbench/app/text';
import { isPinned, LIMITS, type HistoryEntry, type Limit } from './history';

export type History = {
  entries: Signal<readonly HistoryEntry[]>;
  limit: Signal<Limit>;
  failure(): unknown;
  setWatcherFailure(reason: unknown): void;
  rememberEntry(entry: HistoryEntry): void;
  setLimit(limit: Limit): void;
  togglePin(id: string, onError?: (reason: unknown) => void): void;
  remove(id: string): void;
  clear(): void;
};

export function HistorySettings(props: { history: History }): JSX.Element {
  const { history } = props;
  const pinnedCount = () => history.entries().filter(isPinned).length;
  const unpinnedCount = () => history.entries().length - pinnedCount();
  const clearDescription = () => {
    const base = tr('{count} entries', { count: unpinnedCount() });
    const pinned = pinnedCount();
    return pinned > 0 ? `${base} · ${tr('{count} pinned', { count: pinned })}` : base;
  };
  return (
    <SettingsBody>
      <SettingsSection
        note={tr(
          'Unpinned history stays in memory until Maka quits. Pinned items are saved locally. Copies marked private are skipped.',
        )}
      >
        <SettingsAnchor id="entries-kept">
          <SettingsSegmented
            label={tr('Entries kept')}
            value={String(history.limit())}
            choices={LIMITS.map((limit) => ({ value: String(limit), title: String(limit) }))}
            change={(value) => history.setLimit(Number(value) as Limit)}
          />
        </SettingsAnchor>
        <SettingsAnchor id="clear-history">
          <SettingsRow
            label={tr('Clear history')}
            description={clearDescription()}
            trailing={
              <DestructiveActionPattern
                path="confirm"
                surface="group"
                triggerLabel={tr('Clear')}
                triggerEmphasis="default"
                triggerSize="sm"
                confirmTitle={tr('Clear history')}
                confirmDescription={clearDescription()}
                confirmLabel={tr('Clear history')}
                cancelLabel={tr('Cancel')}
                disabled={unpinnedCount() === 0}
                onExecute={() => history.clear()}
              />
            }
          />
        </SettingsAnchor>
      </SettingsSection>
      <If when={history.failure() !== null}>
        <SettingsProblem
          message={renderText(
            errorText(history.failure(), 'Could not load or save clipboard history settings.'),
          )}
        />
      </If>
    </SettingsBody>
  );
}
