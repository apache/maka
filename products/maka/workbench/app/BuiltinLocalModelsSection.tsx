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

import { PILL } from '@maka-agent/ui/tokens';
import { cleanup, signal, Text, View, type JSX } from 'nsh';
import {
  extractBuiltinLocalModelViews,
  formatAccelerationLabelKey,
  formatModelBytes,
  isActiveBuiltinPolishModel,
  resolveLocalLlmAcceleration,
  type BuiltinLocalModelView,
} from './builtinLocalModelsCore';
import { dictationPreferences as dictation, supportsDictation } from './dictationPreferences';
import { getSharedVoiceAssetsController } from './DictationSettings';
import type { DictationPolishPolicy, VoiceAssetsController } from './dictationSettingsCore';
import { InlineCallout } from './Feedback';
import { createHost, uiHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { SettingsAnchor } from './SettingsAnchor';
import { SettingsButton, SettingsRow, SettingsSection } from './SettingsPage';
import { createSettingsOperations, type SettingsOperations } from './settingsOperations';
import { C, fontSizes, lineWidth, radius } from './ui';

export function BuiltinLocalModelsSection(props: {
  operations?: SettingsOperations;
  voiceAssets?: VoiceAssetsController;
  polishPolicy?: () => DictationPolishPolicy | null;
  onSelectDictationPolish?: (connectionId: string, modelId: string) => Promise<void>;
  disabled?: () => boolean;
  onModelsChanged?: () => void;
}): JSX.Element {
  const operations = props.operations ?? createSettingsOperations(createHost(uiHost));
  const assetsController = props.voiceAssets ?? getSharedVoiceAssetsController();
  const applyingPolishId = signal<string | null>(null);
  const localError = signal<string | null>(null);
  let pollTimer: ReturnType<typeof setInterval> | null = null;

  const stopPolling = () => {
    if (pollTimer !== null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };

  const detachAssets = assetsController.attach({
    operations,
    externalBusy: () => Boolean(props.disabled?.()) || applyingPolishId() !== null,
    onDownloadingChange: (downloading) => {
      if (downloading) {
        if (pollTimer === null) {
          pollTimer = setInterval(() => {
            void assetsController.refresh({ verify: false });
          }, 1200);
        }
      } else {
        stopPolling();
      }
    },
  });

  void assetsController.refresh({ verify: false });

  if (!props.polishPolicy && supportsDictation()) {
    void dictation.refresh().catch(() => {});
  }

  cleanup(() => {
    stopPolling();
    detachAssets();
  });

  const status = () => assetsController.status();
  const acceleration = () => resolveLocalLlmAcceleration(status());
  const models = () => extractBuiltinLocalModelViews(status());
  const builtinConnectionId = () => status()?.builtinLocalConnectionId ?? null;
  const polishPolicy = () =>
    props.polishPolicy ? props.polishPolicy() : (dictation.policy()?.polish ?? null);
  const sectionBusy = () =>
    Boolean(props.disabled?.()) ||
    assetsController.installingId() !== null ||
    assetsController.removingId() !== null ||
    assetsController.cancellingId() !== null ||
    applyingPolishId() !== null;

  const handleInstall = async (modelId: string) => {
    localError.set(null);
    await assetsController.install(modelId);
    props.onModelsChanged?.();
    if (supportsDictation()) {
      void dictation.refresh({ force: true }).catch(() => {});
    }
  };

  const handleRemove = async (modelId: string) => {
    localError.set(null);
    await assetsController.remove(modelId);
    props.onModelsChanged?.();
    if (supportsDictation()) {
      void dictation.refresh({ force: true }).catch(() => {});
    }
  };

  const handleSetDictationPolish = async (modelId: string) => {
    if (sectionBusy()) return;
    localError.set(null);
    applyingPolishId.set(modelId);
    try {
      let connectionId = builtinConnectionId();
      if (!connectionId) {
        const refreshed = await assetsController.refresh({ verify: false });
        connectionId = refreshed?.builtinLocalConnectionId ?? null;
      }
      if (!connectionId) {
        localError.set(tr('Built-in local model connection is not ready yet. Try again.'));
        return;
      }
      if (props.onSelectDictationPolish) {
        await props.onSelectDictationPolish(connectionId, modelId);
      } else {
        const modelOutcome = await dictation.setPolishModel({ connectionId, modelId });
        if (!modelOutcome) {
          localError.set(
            dictation.error() || tr('Could not set built-in local model for dictation polishing.'),
          );
          return;
        }
        if (!dictation.policy()?.polish?.enabled) {
          const enableOutcome = await dictation.setPolishEnabled(true);
          if (!enableOutcome) {
            localError.set(
              dictation.error() ||
                tr('Could not set built-in local model for dictation polishing.'),
            );
            return;
          }
        }
      }
      props.onModelsChanged?.();
    } catch (err) {
      const detail = err instanceof Error && err.message ? err.message : '';
      localError.set(detail || tr('Could not set built-in local model for dictation polishing.'));
    } finally {
      applyingPolishId.set(null);
    }
  };

  const describeModel = (item: BuiltinLocalModelView): string => {
    const tierNote =
      item.tierKey === 'fast'
        ? tr('Fast offline dictation polish and lightweight tasks')
        : tr('Higher-quality offline polishing and general local chat');
    const sizeText = formatModelBytes(
      item.installedBytes > 0 ? item.installedBytes : item.expectedBytes,
    );
    const meta = `${item.license} · ${sizeText}`;
    if (item.state === 'downloading') {
      return tr('{note} · Downloading {percent}% ({downloaded} / {total})', {
        note: tierNote,
        percent: item.progressPercent,
        downloaded: formatModelBytes(item.downloadedBytes),
        total: formatModelBytes(item.expectedBytes),
      });
    }
    if (item.state === 'installed') {
      return tr('{note} · {meta} · Installed', { note: tierNote, meta });
    }
    if (item.state === 'corrupted') {
      return tr('{note} · {meta} · Verification failed', { note: tierNote, meta });
    }
    return `${tierNote} · ${meta}`;
  };

  const showDictationPolishAction = () => supportsDictation();
  const displayError = () => localError() ?? assetsController.displayError();

  return (
    <SettingsAnchor id="builtin-local-models">
      <SettingsSection
        title={tr('Built-in Local Models')}
        titleTag={tr(formatAccelerationLabelKey(acceleration()))}
        description={
          <Text style={{ fontSize: fontSizes.caption, color: C.muted }}>
            {acceleration() === 'metal'
              ? tr(
                  'Open-weight Apache-2.0 models run privately on this device with Metal GPU acceleration. Downloaded models work for offline dictation polishing and regular chats.',
                )
              : tr(
                  'Open-weight Apache-2.0 models run privately on this device on CPU (slower than Metal GPU). Downloaded models work for offline dictation polishing and regular chats.',
                )}
          </Text>
        }
      >
        <If when={Boolean(displayError())}>
          <View style={{ paddingHorizontal: 14, paddingTop: 10, paddingBottom: 4 }}>
            <InlineCallout tone="warning" message={displayError() ?? ''} />
          </View>
        </If>

        <Each of={models()} key={(item) => item.id}>
          {(item) => {
            const isDownloading = () =>
              item().state === 'downloading' || assetsController.installingId() === item().id;
            const isInstalled = () => item().state === 'installed';
            const isActivePolish = () =>
              isInstalled() &&
              isActiveBuiltinPolishModel(polishPolicy(), builtinConnectionId(), item().id);

            return (
              <SettingsRow
                label={item().displayName}
                description={describeModel(item())}
                below={
                  <If when={isDownloading()}>
                    <View
                      style={{
                        height: 4,
                        borderRadius: radius(PILL),
                        backgroundColor: C.line,
                        overflow: 'hidden',
                        marginTop: 4,
                      }}
                    >
                      <View
                        style={{
                          height: 4,
                          width: `${Math.max(4, item().progressPercent)}%`,
                          borderRadius: radius(PILL),
                          backgroundColor: C.accent,
                        }}
                      />
                    </View>
                  </If>
                }
                trailing={
                  <If
                    when={isDownloading()}
                    else={
                      <If
                        when={isInstalled()}
                        else={
                          <SettingsButton
                            label={item().state === 'corrupted' ? tr('Reinstall') : tr('Download')}
                            tone={item().tierKey === 'fast' ? 'primary' : undefined}
                            disabled={sectionBusy()}
                            onPress={() => void handleInstall(item().id)}
                          />
                        }
                      >
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                          <If when={isActivePolish()}>
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 5,
                                paddingHorizontal: 10,
                                paddingVertical: 4,
                                borderRadius: radius(PILL),
                                backgroundColor: C.raised,
                                borderWidth: lineWidth(),
                                borderColor: C.line,
                              }}
                            >
                              <Icon name="check" size={12} color={C.accent} />
                              <Text
                                style={{
                                  fontSize: fontSizes.caption,
                                  fontWeight: '500',
                                  color: C.secondary,
                                }}
                              >
                                {tr('Dictation polish')}
                              </Text>
                            </View>
                          </If>
                          <If when={showDictationPolishAction() && !isActivePolish()}>
                            <SettingsButton
                              label={tr('Use for dictation polish')}
                              disabled={sectionBusy()}
                              loading={applyingPolishId() === item().id}
                              onPress={() => void handleSetDictationPolish(item().id)}
                            />
                          </If>
                          <SettingsButton
                            label={tr('Delete')}
                            tone="danger"
                            disabled={sectionBusy()}
                            loading={assetsController.removingId() === item().id}
                            onPress={() => void handleRemove(item().id)}
                          />
                        </View>
                      </If>
                    }
                  >
                    <SettingsButton
                      label={tr('Cancel')}
                      disabled={!assetsController.canCancel(item().id)}
                      loading={assetsController.cancellingId() === item().id}
                      onPress={() => void assetsController.cancel(item().id)}
                    />
                  </If>
                }
              />
            );
          }}
        </Each>
      </SettingsSection>
    </SettingsAnchor>
  );
}
