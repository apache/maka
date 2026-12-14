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

import { AppIconSettings } from './AppIconSettings';
import { appIconLabel } from './appIconCatalog';
import { appIcons, supportsAppIcon } from './appIcons';
import { SettingsAnchor } from './SettingsAnchor';
import { BrandIcon } from './BrandIcon';
import { DictationMicrophoneSelect } from './DictationMicrophoneSelect';
import { dictationPreferences as dictation, supportsDictation } from './dictationPreferences';
import {
  colorScheme,
  Image,
  inputAction,
  openUrl,
  platform,
  signal,
  Text,
  View,
  windowSize,
} from 'nsh';
import { Menu, MenuItem, Select } from 'nsh/base';
import type {
  LanguagePreference,
  ProfileAvatar as Avatar,
  SettingsAssistantPreferences,
} from '../../../../packages/plugin-sdk/src/index.js';
import { tr, type MessageKey } from './locale';
import {
  assistantLanguages,
  type GeneralAction,
  type GeneralSettingsOwner,
} from './generalSettingsState.ts';
import { ComposerToolbarSettings } from './ComposerToolbarSettings';
import { PromptTemplatesSettings } from './PromptTemplatesSettings';
import { promptTemplates } from './promptTemplates';
import { composerToolbar } from './composerToolbar';
import {
  appUpdater,
  canConfigureScheduledRestart,
  formatRestartTime,
  RESTART_HOUR_CHOICES,
  restartMinuteChoices,
  splitRestartTime,
} from './appUpdater';
import {
  extractPreUpdateHighlights,
  extractPreUpdateReleaseUrl,
  sanitizeWhatsNewExternalUrl,
} from './whatsNewCore';
import { whatsNew } from './whatsNewState';
import { UiScaleSettings } from './UiScaleSettings';
import { PredictionSettings } from './PredictionSettings';
import { uiScale } from './uiScale';
import {
  appearance,
  colorThemes,
  exportImageThemes,
  maxFontWeight,
  maxTextSize,
  minFontWeight,
  minTextSize,
  trayIcons,
  type ChatLineSpacing,
  type ExportImageTheme,
  type TrayIcon,
} from './appearance';
import { trayIconArtwork } from './trayIcon';
import { trayMenuPreferences } from './trayMenuPreferences';
import { TrayMenuSettings } from './TrayMenuSettings';
import { unchanged } from './look';
import { lookLabel, ThemeEditor, themeLabel } from './ThemeEditor';
import { LoadingIndicator, SettingsSkeleton } from './Loading';
import { ProfileAvatar } from './ProfileAvatar';
import { Icon } from './Icon';
import {
  cardRaisedActiveStyle,
  cardRaisedHoverStyle,
  SettingsBody,
  SettingsButton,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
  SettingsTextArea,
} from './SettingsPage';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  controlDisabledStyle,
  floatingStyle,
  fontWeights,
  IconButton,
  interactiveTransition,
  lineWidth,
  menuRowHoverStyle,
  menuRowStyle,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  stateLayer,
} from './ui';

const avatarChoices = [
  { avatar: null, label: 'Default avatar' },
  { avatar: 'blue', label: 'Blue avatar' },
  { avatar: 'green', label: 'Green avatar' },
  { avatar: 'rose', label: 'Rose avatar' },
  { avatar: 'amber', label: 'Amber avatar' },
] satisfies { avatar: Avatar | null; label: MessageKey }[];

export function GeneralSettings(props: {
  owner: GeneralSettingsOwner;
  addConnection: () => void;
  reservedSlashTriggers?: () => ReadonlySet<string>;
  createPromptTemplate?: () => number;
}) {
  const owner = props.owner;
  return (
    <>
      <Each of={[owner.action()]} key={(request) => JSON.stringify(request)}>
        {(action) => {
          const request = action();
          if (request.kind === 'root') return <GeneralRoot owner={owner} request={request} />;
          if (request.kind === 'globalInstructions')
            return <GlobalInstructionsEditor owner={owner} request={request} />;
          if (request.kind === 'dictation')
            return <DictationSettings addConnection={props.addConnection} />;
          if (request.kind === 'appIcon') return <AppIconSettings />;
          if (request.kind === 'trayMenu') return <TrayMenuSettings />;
          if (request.kind === 'theme') return <ThemeEditor />;
          if (request.kind === 'promptTemplates')
            return (
              <PromptTemplatesSettings
                owner={owner}
                reservedSlashTriggers={props.reservedSlashTriggers ?? (() => new Set())}
                createTrigger={props.createPromptTemplate}
              />
            );
          if (request.kind === 'predictions')
            return <PredictionSettings owner={owner} request={request} />;
          return <PreferenceEditor owner={owner} request={request} />;
        }}
      </Each>
      <If when={owner.discarding.asking()}>
        <SettingsDiscard
          name={owner.title()}
          onDiscard={owner.discarding.discard}
          onKeep={owner.discarding.keep}
        />
      </If>
    </>
  );
}

function GeneralRoot(props: { owner: GeneralSettingsOwner; request: GeneralAction }) {
  const owner = props.owner;
  const request = props.request;
  const facts = owner.facts;
  if (supportsDictation())
    void dictation
      .initialize()
      .then(() => (dictation.enabled() ? dictation.refresh() : undefined))
      .catch((e) => dictation.error.set(String(e)));
  const toggle = (kind: 'instructions' | 'titles' | 'predictions') =>
    inputAction(owner.toggle, { request, kind });
  const open = (kind: 'personalization' | 'compaction' | 'shell' | 'predictions') =>
    inputAction(owner.open, { request, kind });
  const scrollTick = signal(0);
  return (
    <SettingsBody onScroll={() => scrollTick.set(scrollTick() + 1)}>
      <SettingsSection>
        <SettingsAnchor id="personalization">
          <SettingsRow
            label={tr('Personalization')}
            description={facts()?.displayName.trim() || undefined}
            accessibilityLabel={tr('Edit personalization')}
            opens
            disabled={owner.disabled()}
            onPress={open('personalization')}
          />
        </SettingsAnchor>
      </SettingsSection>
      <SettingsAnchor id="appearance-language">
        <SettingsSection title={tr('Appearance & language')}>
          <If when={appearance.supported}>
            <AppearanceRows
              openTheme={inputAction(owner.openLocalEditor, { request, kind: 'theme' as const })}
              openAppIcon={inputAction(owner.openLocalEditor, {
                request,
                kind: 'appIcon' as const,
              })}
              openTrayMenu={inputAction(owner.openLocalEditor, {
                request,
                kind: 'trayMenu' as const,
              })}
            />
          </If>
          {/* A terminal without pixel scaling is sized by its font; a desktop window has neither. */}
          <If when={uiScale.supported || platform.idiom === 'terminal'}>
            <SettingsAnchor id="interface-scale">
              <UiScaleSettings />
            </SettingsAnchor>
          </If>
          <If when={facts()}>
            <SettingsAnchor id="language">
              <SettingsSelect
                label={tr('Language')}
                description={tr('Language used by the interface and assistant.')}
                value={facts()?.language ?? 'auto'}
                disabled={owner.disabled()}
                choices={assistantLanguages().map((item) => ({
                  value: item.value,
                  title: item.label,
                }))}
                change={(value) =>
                  owner.language({ request, preference: value as LanguagePreference })
                }
              />
            </SettingsAnchor>
          </If>
        </SettingsSection>
      </SettingsAnchor>
      <If when={composerToolbar.supported}>
        <ComposerToolbarSettings scrollTick={scrollTick} />
      </If>
      <If
        when={facts()}
        else={
          <If when={owner.loading()} else={<SettingsProblem retry={owner.refresh} />}>
            <SettingsSkeleton padded={false} rows={3} label={tr('Reading preferences…')} />
          </If>
        }
      >
        <SettingsAnchor id="conversations">
          <SettingsSection title={tr('Conversations')}>
            <If when={supportsDictation()}>
              <SettingsAnchor id="dictation">
                <SettingsRow
                  label={tr('Dictation')}
                  description={dictation.description()}
                  opens
                  onPress={inputAction(owner.open, { request, kind: 'dictation' as const })}
                />
              </SettingsAnchor>
            </If>
            <SettingsAnchor id="message-predictions">
              <SettingsSwitch
                label={tr('Message predictions')}
                description={tr('Suggest your next message from the conversation.')}
                checked={facts()?.predictions.enabled ?? false}
                disabled={owner.disabled()}
                onPress={toggle('predictions')}
              />
            </SettingsAnchor>
            <SettingsAnchor id="prediction-settings">
              <SettingsRow
                label={tr('Prediction settings…')}
                accessibilityLabel={tr('Configure message predictions')}
                opens
                disabled={owner.disabled()}
                onPress={open('predictions')}
              />
            </SettingsAnchor>
            <SettingsAnchor id="workspace-instructions">
              <SettingsSwitch
                label={tr('Workspace instructions')}
                checked={facts()?.workspaceInstructions ?? false}
                disabled={owner.disabled()}
                onPress={toggle('instructions')}
              />
            </SettingsAnchor>
            <SettingsAnchor id="default-sandbox-policy">
              <SettingsSelect
                label={tr('Default sandbox policy')}
                description={tr('Applied to new conversations.')}
                value={facts()?.defaultSandboxMode ?? 'workspace-write'}
                disabled={owner.disabled()}
                choices={[
                  { value: 'read-only', title: tr('Read only') },
                  { value: 'workspace-write', title: tr('Workspace write') },
                  { value: 'danger-full-access', title: tr('Full access · Sandbox off') },
                ]}
                change={(mode) =>
                  owner.sandboxMode({
                    request,
                    mode: mode as SettingsAssistantPreferences['defaultSandboxMode'],
                  })
                }
              />
            </SettingsAnchor>
            <SettingsAnchor id="automatic-shell-titles">
              <SettingsSwitch
                label={tr('Automatic shell titles')}
                checked={facts()?.shell.titles ?? false}
                disabled={owner.disabled()}
                onPress={toggle('titles')}
              />
            </SettingsAnchor>
            <If when={platform.os === 'windows'}>
              <SettingsAnchor id="bash-tool-shell">
                <SettingsRow
                  label={tr('Bash tool shell')}
                  description={
                    facts()?.shell.preference === 'git_bash' ? tr('Git Bash') : tr('Automatic')
                  }
                  opens
                  disabled={owner.disabled()}
                  onPress={open('shell')}
                />
              </SettingsAnchor>
            </If>
          </SettingsSection>
        </SettingsAnchor>
      </If>
      <SettingsAnchor id="instructions">
        <SettingsSection
          title={tr('Instructions')}
          note={
            facts()?.workspaceInstructions === false
              ? tr('Workspace instructions are off, so global instructions are not applied.')
              : undefined
          }
        >
          <SettingsAnchor id="global-instructions">
            <SettingsRow
              label={tr('Global instructions')}
              description={tr('Edit the global AGENTS.md used by the assistant.')}
              accessibilityLabel={tr('Edit global instructions')}
              opens
              disabled={owner.blocked()}
              onPress={inputAction(owner.openGlobal, request)}
            />
          </SettingsAnchor>
          <If when={facts()}>
            <SettingsAnchor id="compaction-prompt">
              <SettingsRow
                label={tr('Compaction prompt')}
                description={tr('Instructions for summarizing conversation context.')}
                accessibilityLabel={tr('Edit compaction prompt')}
                opens
                disabled={owner.disabled()}
                onPress={open('compaction')}
              />
            </SettingsAnchor>
          </If>
          <SettingsAnchor id="prompt-templates">
            <SettingsRow
              label={tr('Prompt templates')}
              description={
                promptTemplates.templates(owner.rootId).length > 0
                  ? tr('promptTemplates.count', {
                      count: promptTemplates.templates(owner.rootId).length,
                    })
                  : tr('Reusable / shortcuts for the composer.')
              }
              accessibilityLabel={tr('Manage prompt templates')}
              opens
              onPress={inputAction(owner.openLocalEditor, {
                request,
                kind: 'promptTemplates' as const,
              })}
            />
          </SettingsAnchor>
        </SettingsSection>
      </SettingsAnchor>
      <UpdatesSection />
    </SettingsBody>
  );
}

function DictationSettings(props: { addConnection(): void }) {
  void dictation.initialize();
  if (dictation.enabled()) void dictation.refresh().catch((e) => dictation.error.set(String(e)));
  return (
    <SettingsBody>
      <SettingsSection>
        <SettingsAnchor id="enable-dictation">
          <SettingsSwitch
            label={tr('Enable dictation')}
            description={tr('Use the microphone in chats and Quick Tools.')}
            checked={dictation.enabled()}
            disabled={dictation.busy()}
            onPress={() => void dictation.save('enabled', String(!dictation.enabled()))}
          />
        </SettingsAnchor>
        <DictationMicrophoneSelect />
      </SettingsSection>
      <If when={dictation.enabled()}>
        <SettingsSection>
          <SettingsSwitch
            label={tr('Listen when Quick Tools opens')}
            checked={dictation.listenOnOpen()}
            disabled={dictation.busy()}
            onPress={() => void dictation.save('listenOnOpen', String(!dictation.listenOnOpen()))}
          />
        </SettingsSection>
        <SettingsSection note={tr('Dictation uses the API key from this connection.')}>
          <SettingsRow
            label={tr('Transcription service')}
            leading={<BrandIcon id="deepseek" />}
            trailing={<Text style={{ ...bodyTextStyle, color: C.secondary }}>DeepSeek</Text>}
          />
          <If
            when={dictation.connections().length > 0}
            else={
              <SettingsRow
                label={tr('Add a DeepSeek connection')}
                description={dictation.useLegacy() ? tr('Saved dictation key') : undefined}
                opens
                onPress={props.addConnection}
              />
            }
          >
            <SettingsSelect
              label={tr('Model connection')}
              preview={
                <If when={!!dictation.current()}>
                  <BrandIcon id="deepseek" size={16} />
                </If>
              }
              choicePreview={() => <BrandIcon id="deepseek" size={16} />}
              value={
                dictation.current()?.basis.connectionId ?? (dictation.useLegacy() ? 'legacy' : '')
              }
              choices={[
                ...dictation
                  .connections()
                  .map((c) => ({ value: c.basis.connectionId, title: c.name })),
                ...(dictation.legacy()
                  ? [{ value: 'legacy', title: tr('Saved dictation key') }]
                  : []),
              ]}
              placeholder={tr('Choose a model connection')}
              disabled={dictation.busy()}
              change={(value) => void dictation.save('connection', value)}
            />
          </If>
        </SettingsSection>
      </If>
      <If when={!!dictation.error()}>
        <SettingsProblem message={dictation.error()} />
      </If>
    </SettingsBody>
  );
}

function PreferenceEditor(props: { owner: GeneralSettingsOwner; request: GeneralAction }) {
  const owner = props.owner;
  const request = props.request;
  const shellEditor = () => {
    const editor = owner.editor();
    return editor?.kind === 'shell' ? editor : null;
  };
  const name = () => {
    const editor = owner.editor();
    return editor?.kind === 'personalization' ? editor.displayName : '';
  };
  const avatar = () => {
    const editor = owner.editor();
    return editor?.kind === 'personalization' ? editor.avatar : null;
  };
  const prompt = () => {
    const editor = owner.editor();
    return editor?.kind === 'compaction' ? editor.prompt : '';
  };
  return (
    <SettingsBody
      footer={
        <SettingsFormFooter
          saveLabel={tr('Save this preference')}
          canSave={!owner.disabled() && owner.dirty()}
          busy={owner.busy()}
          save={inputAction(owner.save, request)}
          cancel={inputAction(owner.cancel, request)}
        />
      }
    >
      <If when={request.kind === 'shell'}>
        <SettingsSection
          note={tr(
            'Automatic uses PowerShell first on Windows. Git Bash overrides only this Runtime Host.',
          )}
        >
          <SettingsSelect
            label={tr('Bash tool shell')}
            value={shellEditor()?.preference ?? 'auto'}
            disabled={owner.disabled()}
            choices={[
              { value: 'auto', title: tr('Automatic') },
              { value: 'git_bash', title: tr('Git Bash') },
            ]}
            change={(value) =>
              owner.editShell({
                request,
                change: { preference: value as 'auto' | 'git_bash' },
              })
            }
          />
          <If when={shellEditor()?.preference === 'git_bash'}>
            <SettingsInput
              label={tr('Git Bash executable')}
              value={shellEditor()?.executable ?? ''}
              change={(text) => owner.editShell({ request, change: { executable: text } })}
              disabled={owner.disabled()}
            />
          </If>
        </SettingsSection>
      </If>
      <If when={request.kind === 'personalization'}>
        <SettingsSection>
          <View style={{ flexDirection: 'row', alignItems: 'center', paddingLeft: 12, gap: 4 }}>
            <Menu
              align="start"
              offset={6}
              margin={8}
              popupStyle={floatingStyle()}
              trigger={
                <Button
                  accessibilityLabel={tr('Change avatar')}
                  disabled={owner.disabled()}
                  style={{ padding: 4, borderRadius: 24 }}
                  focusStyle={quietFocusStyle()}
                >
                  <ProfileAvatar name={name()} avatar={avatar()} size={40} />
                  <View
                    style={{
                      position: 'absolute',
                      right: 0,
                      bottom: 0,
                      padding: 3,
                      borderRadius: 9,
                      backgroundColor: C.cardRaised,
                      pointerEvents: 'none',
                    }}
                  >
                    <Icon name="edit" size={11} color={C.secondary} />
                  </View>
                </Button>
              }
            >
              <Each of={avatarChoices} key={(item) => item.label}>
                {(item) => (
                  <MenuItem
                    accessibilityLabel={tr(item().label)}
                    onSelect={() => owner.editAvatar(request, item().avatar)}
                    style={{ ...menuRowStyle(), minWidth: 160, gap: 8 }}
                    hoverStyle={menuRowHoverStyle()}
                  >
                    <ProfileAvatar name={name()} avatar={item().avatar} size={24} />
                    <Text style={{ ...bodyTextStyle, color: C.text, flex: 1 }}>
                      {tr(item().label)}
                    </Text>
                    <If when={item().avatar === avatar()}>
                      <Icon name="check" size={14} color={C.accentText} />
                    </If>
                  </MenuItem>
                )}
              </Each>
            </Menu>
            <View style={{ flex: 1, minWidth: 0 }}>
              <SettingsInput
                label={tr('Display name')}
                value={name()}
                change={(text) => owner.editName(request, text)}
                disabled={owner.disabled()}
                autoFocus
              />
            </View>
          </View>
        </SettingsSection>
      </If>
      <If when={request.kind === 'compaction'}>
        <SettingsSection
          trailing={
            <SettingsButton
              label={tr('Use default prompt')}
              accessibilityLabel={tr('Use Host default')}
              tone="quiet"
              disabled={owner.disabled()}
              onPress={inputAction(owner.useDefault, request)}
            />
          }
        >
          <SettingsTextArea
            label={tr('Compaction prompt')}
            value={prompt()}
            lines={16}
            change={(text) => owner.editPrompt(request, text)}
            disabled={owner.disabled()}
          />
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}

function GlobalInstructionsEditor(props: { owner: GeneralSettingsOwner; request: GeneralAction }) {
  const owner = props.owner;
  const request = props.request;
  const document = owner.globalDocument;
  return (
    <SettingsBody
      footer={
        <SettingsFormFooter
          saveLabel={tr('Save global instructions')}
          canSave={!owner.saveDisabled()}
          busy={owner.busy()}
          save={inputAction(owner.save, request)}
          cancel={inputAction(owner.cancel, request)}
          extra={
            <If when={owner.dirty() || document()?.conflict}>
              <SettingsButton
                label={tr('Reload (discard edits)')}
                tone="quiet"
                disabled={owner.blocked()}
                onPress={inputAction(owner.reloadGlobal, request)}
              />
            </If>
          }
        />
      }
    >
      <If when={owner.loading() && !document()}>
        <SettingsSkeleton padded={false} rows={2} label={tr('Reading global instructions…')} />
      </If>
      <If when={document()}>
        <SettingsSection
          title={document()?.basis.path}
          note={
            document()?.conflict
              ? tr(
                  'Source changed. Your draft is preserved. Reload the source before saving again.',
                )
              : document()?.basis.exists === false
                ? tr('This file does not exist. Saving will create it.')
                : owner.facts()?.workspaceInstructions === false
                  ? tr('Workspace instructions are off, so global instructions are not applied.')
                  : undefined
          }
        >
          <SettingsTextArea
            label={tr('Global instructions')}
            value={document()?.content ?? ''}
            lines={18}
            monospace
            change={(content) => owner.editGlobal(request, content)}
            disabled={owner.disabled()}
          />
        </SettingsSection>
      </If>
      <If when={!document() && !owner.loading()}>
        <SettingsProblem retry={inputAction(owner.reloadGlobal, request)} />
      </If>
    </SettingsBody>
  );
}

function TimePartSelect(props: {
  label: string;
  value: string;
  choices: { value: string; title: string }[];
  onSelect(next: string): void;
}) {
  const terminal = platform.idiom === 'terminal';
  return (
    <Select
      items={props.choices}
      value={props.value}
      onChange={({ value }) => {
        if (value !== null && value !== props.value) props.onSelect(value);
      }}
      accessibilityLabel={props.label}
      offset={4}
      margin={8}
      align="end"
      popupStyle={{
        ...floatingStyle(),
        minWidth: 88,
        maxHeight: Math.min(280, Math.max(0, windowSize().height - 16)),
      }}
      trigger={
        <View
          style={{
            ...interactiveTransition(),
            minHeight: terminal ? 16 : 28,
            paddingLeft: terminal ? 0 : 10,
            paddingRight: terminal ? 0 : 6,
            borderRadius: terminal ? radius(8) : radius(PILL),
            backgroundColor: terminal ? undefined : C.cardRaised,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
          }}
          hoverStyle={cardRaisedHoverStyle()}
          activeStyle={cardRaisedActiveStyle()}
          focusVisibleStyle={quietFocusStyle()}
          disabledStyle={controlDisabledStyle}
        >
          <Text style={{ ...captionTextStyle, lineHeight: terminal ? 16 : 20, color: C.text }}>
            {props.value}
          </Text>
          <Icon name="down" color={C.muted} size={14} />
        </View>
      }
      itemClass={`rounded-lg focus:bg-[${stateLayer('hover')}]`}
      renderItem={(item) => (
        <View style={menuRowStyle()}>
          <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>{item.title}</Text>
          <View style={{ width: 16 }}>
            <If when={item.value === props.value}>
              <Icon name="check" color={C.accentText} />
            </If>
          </View>
        </View>
      )}
    />
  );
}

function UpdatesSection() {
  appUpdater.init();
  const channelLabel = () => {
    switch (appUpdater.snapshot()?.channel) {
      case 'nightly':
        return tr('Nightly (unofficial developer build)');
      case 'release':
        return tr('Release');
      default:
        return tr('Development');
    }
  };
  const description = () => {
    const state = appUpdater.snapshot();
    if (!state) return undefined;
    if (state.channel === 'dev') {
      return tr('Automatic updates are disabled for local development builds.');
    }
    const version = state.available?.version ?? '';
    switch (state.status) {
      case 'checking':
        return tr('Checking for updates…');
      case 'available':
        return state.canInstall
          ? tr('Version {version} is available to download.', { version })
          : tr('Version {version} is available for manual download.', { version });
      case 'downloading': {
        const pct = appUpdater.progressPercent();
        return pct === null
          ? tr('Downloading update {version}…', { version })
          : tr('Downloading update {version}… {percent}%', { version, percent: String(pct) });
      }
      case 'ready':
        return tr(
          'Update {version} is ready. Maka Host will restart to apply it; active runs resume automatically.',
          { version },
        );
      case 'installing':
        return tr('Stopping Maka Host and applying update…');
      case 'upToDate':
        return tr('You are on the latest build for this channel.');
      case 'error':
        return undefined;
      default:
        return tr('Check for updates on this channel.');
    }
  };
  const errorMessage = () => {
    const state = appUpdater.snapshot();
    if (!state || state.channel === 'dev') return undefined;
    if (state.status === 'error') return state.error ?? tr('Update check failed.');
    if (state.status === 'ready' && state.error) return state.error;
    return undefined;
  };
  const busy = () => {
    const status = appUpdater.snapshot()?.status;
    return status === 'checking' || status === 'downloading' || status === 'installing';
  };
  const prefs = () => appUpdater.preferences();
  const timeParts = () => splitRestartTime(prefs().scheduledRestartTime);
  const canSchedule = () => canConfigureScheduledRestart(appUpdater.snapshot());
  const isPreUpdateStatus = () => {
    const state = appUpdater.snapshot();
    if (!state || state.channel === 'dev') return false;
    return (
      state.status === 'available' || state.status === 'downloading' || state.status === 'ready'
    );
  };
  const availableVersion = () => appUpdater.snapshot()?.available?.version ?? '';
  const preUpdateHighlights = () =>
    isPreUpdateStatus()
      ? extractPreUpdateHighlights(appUpdater.snapshot()?.available, 3).map((text, index) => ({
          id: `${index}:${text}`,
          text,
        }))
      : [];
  const preUpdateReleaseUrl = () =>
    isPreUpdateStatus() ? extractPreUpdateReleaseUrl(appUpdater.snapshot()?.available) : null;
  const openReleaseNotes = (url: string) => {
    const safe = sanitizeWhatsNewExternalUrl(url);
    if (!safe) return;
    void openUrl(safe).catch(() => undefined);
  };
  const isTerminal = platform.idiom === 'terminal';

  return (
    <If when={appUpdater.snapshot() !== null}>
      <SettingsAnchor id="updates">
        <SettingsSection title={tr('Updates')}>
          <SettingsRow
            label={`${appUpdater.snapshot()?.currentVersion ?? ''} · ${channelLabel()}`}
            description={description()}
            detail={
              <If when={!!errorMessage()}>
                <Text style={{ ...captionTextStyle, color: C.danger }}>{errorMessage()}</Text>
              </If>
            }
            below={
              <>
                <If when={preUpdateHighlights().length > 0}>
                  <View
                    style={{
                      marginTop: isTerminal ? 4 : 8,
                      paddingHorizontal: isTerminal ? 0 : 10,
                      paddingVertical: isTerminal ? 2 : 8,
                      borderRadius: isTerminal ? 0 : radius(8),
                      backgroundColor: isTerminal ? undefined : C.card,
                      borderWidth: isTerminal ? 0 : lineWidth(),
                      borderColor: C.lineSoft,
                      gap: 6,
                    }}
                  >
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: 8,
                      }}
                    >
                      <Text
                        style={[
                          {
                            ...captionTextStyle,
                            fontWeight: fontWeights.medium,
                            color: C.text,
                            flex: 1,
                            minWidth: 0,
                          },
                          { numberOfLines: 1, textOverflow: 'ellipsis' },
                        ]}
                      >
                        {availableVersion()
                          ? tr('Highlights in {version}', { version: availableVersion() })
                          : tr("What's New")}
                      </Text>
                      <If when={preUpdateReleaseUrl() !== null}>
                        <Button
                          accessibilityLabel={tr('Full release notes')}
                          onPress={() => {
                            const url = preUpdateReleaseUrl();
                            if (url) openReleaseNotes(url);
                          }}
                          style={{
                            ...interactiveTransition(),
                            height: 22,
                            paddingHorizontal: 6,
                            borderRadius: radius(PILL),
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 3,
                            flexShrink: 0,
                          }}
                          hoverStyle={quietHoverStyle()}
                          activeStyle={quietActiveStyle()}
                          focusStyle={quietFocusStyle()}
                        >
                          <Text style={{ ...captionTextStyle, color: C.accentText }}>
                            {tr('Full release notes')}
                          </Text>
                          <Icon name="arrow" size={11} color={C.accentText} />
                        </Button>
                      </If>
                    </View>
                    <View style={{ gap: 4 }}>
                      <Each of={preUpdateHighlights()} key={(item) => item.id}>
                        {(item) => (
                          <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 6 }}>
                            <Text style={{ ...captionTextStyle, color: C.muted }}>·</Text>
                            <Text
                              style={[
                                { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {item().text}
                            </Text>
                          </View>
                        )}
                      </Each>
                    </View>
                  </View>
                </If>
                <If when={preUpdateHighlights().length === 0 && preUpdateReleaseUrl() !== null}>
                  <View style={{ marginTop: 4, flexDirection: 'row', alignItems: 'center' }}>
                    <Button
                      accessibilityLabel={tr('Full release notes')}
                      onPress={() => {
                        const url = preUpdateReleaseUrl();
                        if (url) openReleaseNotes(url);
                      }}
                      style={{
                        ...interactiveTransition(),
                        height: 22,
                        paddingHorizontal: 6,
                        borderRadius: radius(PILL),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 3,
                      }}
                      hoverStyle={quietHoverStyle()}
                      activeStyle={quietActiveStyle()}
                      focusStyle={quietFocusStyle()}
                    >
                      <Text style={{ ...captionTextStyle, color: C.accentText }}>
                        {tr('Full release notes')}
                      </Text>
                      <Icon name="arrow" size={11} color={C.accentText} />
                    </Button>
                  </View>
                </If>
              </>
            }
            trailing={
              <If when={appUpdater.snapshot()?.channel !== 'dev'}>
                <If when={busy()}>
                  <LoadingIndicator label={description()} />
                </If>
                <If when={appUpdater.snapshot()?.status === 'ready'}>
                  <SettingsButton
                    tone="primary"
                    label={tr('Restart to update')}
                    onPress={() => void appUpdater.installAndRestart()}
                  />
                </If>
                <If when={appUpdater.snapshot()?.status === 'available'}>
                  <If
                    when={appUpdater.snapshot()?.canInstall === true}
                    else={
                      <SettingsButton
                        tone="primary"
                        label={tr('Open download')}
                        onPress={() => void appUpdater.openDownload()}
                      />
                    }
                  >
                    <SettingsButton
                      tone="primary"
                      label={tr('Download update')}
                      onPress={() => void appUpdater.download()}
                    />
                  </If>
                </If>
                <If
                  when={
                    appUpdater.snapshot()?.status === 'idle' ||
                    appUpdater.snapshot()?.status === 'upToDate' ||
                    appUpdater.snapshot()?.status === 'error'
                  }
                >
                  <SettingsButton
                    label={tr('Check for updates')}
                    onPress={() => void appUpdater.check()}
                  />
                </If>
              </If>
            }
          />
          <If when={appUpdater.snapshot()?.channel !== 'dev'}>
            <SettingsSwitch
              label={tr('Automatically check and download updates')}
              description={tr('Check for and download updates in the background.')}
              detail={
                <If when={!!appUpdater.preferencesError()}>
                  <Text style={{ ...captionTextStyle, color: C.danger }}>
                    {appUpdater.preferencesError() ?? ''}
                  </Text>
                </If>
              }
              checked={prefs().autoCheckAndDownload}
              onPress={() =>
                void appUpdater.setPreferences({
                  autoCheckAndDownload: !prefs().autoCheckAndDownload,
                })
              }
            />
            <If when={canSchedule()}>
              <SettingsSwitch
                label={tr('Schedule daily restart to install updates')}
                description={tr('Restart at the scheduled time when no tasks are running.')}
                checked={prefs().scheduledRestartEnabled}
                onPress={() =>
                  void appUpdater.setPreferences({
                    scheduledRestartEnabled: !prefs().scheduledRestartEnabled,
                  })
                }
              />
              <If when={prefs().scheduledRestartEnabled}>
                <SettingsRow
                  label={tr('Daily restart time')}
                  trailing={
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                      <TimePartSelect
                        label={tr('Restart hour')}
                        value={timeParts().hour}
                        choices={RESTART_HOUR_CHOICES}
                        onSelect={(hour) =>
                          void appUpdater.setPreferences({
                            scheduledRestartTime: formatRestartTime(hour, timeParts().minute),
                          })
                        }
                      />
                      <Text style={{ ...captionTextStyle, color: C.muted }}>:</Text>
                      <TimePartSelect
                        label={tr('Restart minute')}
                        value={timeParts().minute}
                        choices={restartMinuteChoices(timeParts().minute)}
                        onSelect={(minute) =>
                          void appUpdater.setPreferences({
                            scheduledRestartTime: formatRestartTime(timeParts().hour, minute),
                          })
                        }
                      />
                    </View>
                  }
                />
              </If>
            </If>
            <If when={appUpdater.whatsNew() !== null}>
              <SettingsAnchor id="whats-new">
                <SettingsRow
                  label={tr("What's New")}
                  description={tr('See what changed in {version}.', {
                    version: appUpdater.snapshot()?.currentVersion ?? '',
                  })}
                  opens
                  onPress={whatsNew.openManual}
                />
              </SettingsAnchor>
            </If>
          </If>
        </SettingsSection>
      </SettingsAnchor>
    </If>
  );
}

function AppearanceRows(props: { openTheme(): void; openAppIcon(): void; openTrayMenu(): void }) {
  return (
    <>
      <SettingsAnchor id="appearance">
        <SettingsSelect
          label={tr('Appearance')}
          value={appearance.theme()}
          choices={colorThemes.map((theme) => ({ value: theme, title: themeLabel(theme) }))}
          change={(value) => appearance.chooseTheme(value as (typeof colorThemes)[number])}
        />
      </SettingsAnchor>
      <If when={supportsAppIcon}>
        <SettingsAnchor id="app-icon">
          <SettingsRow
            label={tr('appIcon.title')}
            description={appIconLabel(
              appIcons.choices()[colorScheme()] ?? appIcons.choices().light,
            )}
            opens
            onPress={props.openAppIcon}
          />
        </SettingsAnchor>
      </If>
      <SettingsAnchor id="theme">
        <SettingsRow
          label={tr('Theme')}
          description={
            appearance.look() && !unchanged(appearance.shown())
              ? tr('Based on {preset} · Modified', { preset: lookLabel(appearance.shown().base) })
              : lookLabel(appearance.shown().base)
          }
          accessibilityLabel={tr('Edit theme')}
          opens
          onPress={props.openTheme}
        />
      </SettingsAnchor>
      <SettingsAnchor id="text-size">
        <SettingsRow
          label={tr('Text size')}
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <IconButton
                label={tr('Smaller text')}
                icon="minus"
                disabled={appearance.fontSize() <= minTextSize}
                onPress={() => appearance.stepTextSize(-1)}
              />
              <Text
                style={{
                  ...captionTextStyle,
                  minWidth: 24,
                  textAlign: 'center',
                  color: C.text,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {String(appearance.fontSize())}
              </Text>
              <IconButton
                label={tr('Larger text')}
                icon="plus"
                disabled={appearance.fontSize() >= maxTextSize}
                onPress={() => appearance.stepTextSize(1)}
              />
            </View>
          }
        />
      </SettingsAnchor>
      <SettingsAnchor id="text-weight">
        <SettingsRow
          label={tr('Text weight')}
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <IconButton
                label={tr('Lighter text')}
                icon="minus"
                disabled={appearance.fontWeight() <= minFontWeight}
                onPress={() => appearance.stepFontWeight(-1)}
              />
              <Text
                style={{
                  ...captionTextStyle,
                  minWidth: 32,
                  textAlign: 'center',
                  color: C.text,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {String(appearance.fontWeight())}
              </Text>
              <IconButton
                label={tr('Bolder text')}
                icon="plus"
                disabled={appearance.fontWeight() >= maxFontWeight}
                onPress={() => appearance.stepFontWeight(1)}
              />
            </View>
          }
        />
      </SettingsAnchor>
      <SettingsAnchor id="chat-line-spacing">
        <SettingsSelect
          label={tr('Chat body line spacing')}
          value={appearance.chatLineSpacing()}
          choices={[
            { value: 'standard', title: tr('Standard') },
            { value: 'compact', title: tr('Compact') },
          ]}
          change={(value) => appearance.chooseChatLineSpacing(value as ChatLineSpacing)}
        />
      </SettingsAnchor>
      <SettingsAnchor id="export-image-theme">
        <SettingsSelect
          label={tr('Message image export theme')}
          value={appearance.exportImageTheme()}
          choices={exportImageThemes.map((theme) => ({
            value: theme,
            title: exportImageThemeLabel(theme),
          }))}
          change={(value) => appearance.chooseExportImageTheme(value as ExportImageTheme)}
        />
      </SettingsAnchor>
      <SettingsAnchor id="tray-icon">
        <SettingsSelect
          label={trayIconRowLabel()}
          value={appearance.trayIcon()}
          preview={<If when={trayIconShown()}>{(icon) => <TrayArtwork icon={icon()} />}</If>}
          choicePreview={(value) =>
            value === 'none' ? (
              <View style={{ width: 18, height: 18 }} />
            ) : (
              <TrayArtwork icon={value as ShownTrayIcon} />
            )
          }
          choices={trayIcons.map((icon) => ({ value: icon, title: trayIconLabel(icon) }))}
          change={(value) => appearance.chooseTrayIcon(value as TrayIcon)}
        />
      </SettingsAnchor>
      <If when={trayMenuPreferences.supported}>
        <SettingsAnchor id="tray-menu">
          <SettingsRow
            label={platform.os === 'macos' ? tr('Menu bar menu') : tr('System tray menu')}
            description={
              appearance.trayIcon() === 'none'
                ? tr('Shown when icon is visible')
                : tr('{count} items', {
                    count: String(
                      trayMenuPreferences.items().filter((item) => item.kind !== 'separator')
                        .length,
                    ),
                  })
            }
            opens
            onPress={props.openTrayMenu}
          />
        </SettingsAnchor>
      </If>
    </>
  );
}

type ShownTrayIcon = Exclude<TrayIcon, 'none'>;
const trayIconShown = (): ShownTrayIcon | null => {
  const icon = appearance.trayIcon();
  return icon === 'none' ? null : icon;
};
function TrayArtwork(props: { icon: ShownTrayIcon }) {
  return (
    <Image
      src={trayIconArtwork[props.icon]}
      style={[{ width: 18, height: 18, tintColor: C.text }, { pointerEvents: 'none' }]}
    />
  );
}

function trayIconRowLabel() {
  return platform.os === 'macos' ? tr('Menu bar icon') : tr('System tray icon');
}

function exportImageThemeLabel(theme: ExportImageTheme) {
  if (theme === 'light') return tr('Light');
  if (theme === 'dark') return tr('Dark');
  return tr('Follow app');
}

function trayIconLabel(icon: TrayIcon) {
  if (icon === 'line') return tr('Thin line');
  if (icon === 'bold') return tr('Bold line');
  if (icon === 'none') return tr('Hidden');
  return tr('Solid tile');
}
