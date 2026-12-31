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

import { colorScheme, Image, inputAction, platform, signal, Text, View, windowSize } from 'nsh';
import { Menu, MenuItem, Select } from 'nsh/base';
import type {
  BakaChoiceAutoExpire,
  LanguagePreference,
  ProfileAvatar as Avatar,
  SettingsAssistantPreferences,
} from '../../../../packages/plugin-sdk/src/index.js';
import { currentLocale, tr, type MessageKey } from './locale';
import { assistantLanguages, type GeneralSettingsOwner } from './generalSettingsState.ts';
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
import { extractPreUpdateHighlights, extractPreUpdateReleaseUrl } from './whatsNewCore';
import { openReleaseNotesUrl, whatsNew } from './whatsNewState';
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
import { inputSourceChoices, inputSourcePreferences } from './inputSourcePreferences';
import { trayMenuPreferences } from './trayMenuPreferences';
import { TrayMenuSettings } from './TrayMenuSettings';
import { unchanged } from './look';
import { lookLabel, ThemeEditor, themeLabel } from './ThemeEditor';
import { LoadingIndicator, SettingsSkeleton } from './Loading';
import { ProfileAvatar } from './ProfileAvatar';
import { Icon } from './Icon';
import {
  settingsControlActiveStyle,
  settingsControlHoverStyle,
  settingsControlSurfaceStyle,
  SettingsBody,
  SettingsButton,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsStepper,
  SettingsSwitch,
  SettingsTextArea,
} from './SettingsPage';
import {
  Button,
  dropdownMotionConfig,
  FONT_WEIGHTS,
  lookRadius,
  PILL,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

const generalCaptionStyle = () => {
  const theme = useResolvedTheme();
  return { fontSize: theme.typography.fontSizes.secondary, lineHeight: theme.terminal ? 16 : 20 };
};
const generalFocusStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { backgroundColor: theme.colors.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: theme.states.focusRing,
        outlineOffset: -2,
      };
};
const generalDisabledStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal ? { backgroundColor: theme.colors.background } : { opacity: 0.5 };
};
const generalInteractiveTransition = () => {
  const theme = useResolvedTheme();
  return theme.terminal || theme.reducedMotion
    ? {}
    : {
        transition: `colors ${theme.motion.hoverOut}ms ${theme.motion.easeOut}, opacity ${theme.motion.hoverOut}ms ${theme.motion.easeOut}`,
      };
};
const generalFloatingStyle = () => {
  const theme = useResolvedTheme();
  return {
    padding: 4,
    minHeight: 0,
    maxWidth:
      platform.idiom === 'desktop' && platform.os !== 'web'
        ? ('100%' as const)
        : Math.max(0, windowSize().width - 16),
    backgroundColor: theme.surfaces.floating.background,
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.lineSoft,
    borderRadius: lookRadius(theme.look, 12),
    ...(theme.terminal || !theme.surfaces.floating.boxShadow
      ? {}
      : { boxShadow: theme.surfaces.floating.boxShadow }),
  };
};
const generalMenuRowStyle = () => {
  const theme = useResolvedTheme();
  return {
    minHeight: 32,
    paddingHorizontal: 8,
    paddingVertical: theme.terminal ? 8 : 6,
    borderRadius: lookRadius(theme.look, 8),
    flexDirection: 'row' as const,
    alignItems: 'center' as const,
    justifyContent: 'flex-start' as const,
    gap: 8,
  };
};

const avatarChoices = [
  { avatar: null, label: 'Default avatar' },
  { avatar: 'blue', label: 'Blue avatar' },
  { avatar: 'green', label: 'Green avatar' },
  { avatar: 'rose', label: 'Rose avatar' },
  { avatar: 'amber', label: 'Amber avatar' },
] satisfies { avatar: Avatar | null; label: MessageKey }[];

export function GeneralSettings(props: {
  owner: GeneralSettingsOwner;
  reservedSlashTriggers?: () => ReadonlySet<string>;
  createPromptTemplate?: () => number;
}) {
  const owner = props.owner;
  const screen = () => {
    const form = owner.editor();
    if (!form) return { kind: 'root' as const, key: 'root' };
    if (
      form.kind === 'theme' ||
      form.kind === 'appIcon' ||
      form.kind === 'trayMenu' ||
      form.kind === 'promptTemplates'
    ) {
      return { kind: form.kind, key: form.kind };
    }
    return { kind: form.kind, key: `${form.kind}:${form.id}` };
  };
  return (
    <>
      <Each of={[screen()]} key={(entry) => entry.key}>
        {(entry) => {
          const kind = entry().kind;
          if (kind === 'root') return <GeneralRoot owner={owner} />;
          if (kind === 'globalInstructions') return <GlobalInstructionsEditor owner={owner} />;
          if (kind === 'appIcon') return <AppIconSettings />;
          if (kind === 'trayMenu') return <TrayMenuSettings />;
          if (kind === 'theme') return <ThemeEditor />;
          if (kind === 'promptTemplates')
            return (
              <PromptTemplatesSettings
                owner={owner}
                reservedSlashTriggers={props.reservedSlashTriggers ?? (() => new Set())}
                createTrigger={props.createPromptTemplate}
              />
            );
          if (kind === 'predictions') return <PredictionSettings owner={owner} />;
          return <PreferenceEditor owner={owner} kind={kind} />;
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

function GeneralRoot(props: { owner: GeneralSettingsOwner }) {
  const owner = props.owner;
  const facts = owner.facts;
  const toggle = (kind: 'instructions' | 'titles' | 'predictions') =>
    inputAction(owner.toggle, { request: owner.action(), kind });
  const open = (kind: 'personalization' | 'compaction' | 'shell' | 'predictions') =>
    inputAction(owner.open, { request: owner.action(), kind });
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
              openTheme={inputAction(owner.openLocalEditor, {
                request: owner.action(),
                kind: 'theme' as const,
              })}
              openAppIcon={inputAction(owner.openLocalEditor, {
                request: owner.action(),
                kind: 'appIcon' as const,
              })}
              openTrayMenu={inputAction(owner.openLocalEditor, {
                request: owner.action(),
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
                  owner.language({
                    request: owner.action(),
                    preference: value as LanguagePreference,
                  })
                }
              />
            </SettingsAnchor>
          </If>
          <If when={inputSourcePreferences.supported}>
            <SettingsAnchor id="default-input-method">
              <SettingsSelect
                label={tr('Default input method')}
                description={tr('Switch input method automatically when Maka gains focus.')}
                value={inputSourcePreferences.mainWindow() ?? ''}
                choices={inputSourceChoices(inputSourcePreferences.mainWindow())}
                onOpen={() => {
                  void inputSourcePreferences.refreshSources();
                }}
                change={(value) => {
                  void inputSourcePreferences.setMainWindow(value || null);
                }}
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
                    request: owner.action(),
                    mode: mode as SettingsAssistantPreferences['defaultSandboxMode'],
                  })
                }
              />
            </SettingsAnchor>
            <SettingsAnchor id="auto-dismiss-pending-choices">
              <SettingsSelect
                label={tr('Auto-dismiss pending choices')}
                description={tr(
                  'Automatically close unanswered Baka choice cards after this period without waking Baka.',
                )}
                value={facts()?.bakaChoiceAutoExpire ?? 'off'}
                disabled={owner.disabled()}
                choices={[
                  { value: 'off', title: tr('Off') },
                  { value: '24h', title: tr('24 hours') },
                  { value: '3d', title: tr('3 days') },
                  { value: '7d', title: tr('7 days') },
                ]}
                change={(value) =>
                  owner.bakaChoiceAutoExpire({
                    request: owner.action(),
                    value: value as BakaChoiceAutoExpire,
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
              onPress={inputAction(owner.openGlobal, owner.action())}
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
                request: owner.action(),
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

function PreferenceEditor(props: {
  owner: GeneralSettingsOwner;
  kind: 'personalization' | 'compaction' | 'shell';
}) {
  const owner = props.owner;
  const kind = props.kind;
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
          save={inputAction(owner.save, owner.action())}
          cancel={inputAction(owner.cancel, owner.action())}
        />
      }
    >
      <If when={kind === 'shell'}>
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
                request: owner.action(),
                change: { preference: value as 'auto' | 'git_bash' },
              })
            }
          />
          <If when={shellEditor()?.preference === 'git_bash'}>
            <Each of={shellEditor()?.basis.gitBashCandidates ?? []} key={(path) => path}>
              {(path) => (
                <SettingsRow
                  label={tr('Detected Git Bash')}
                  description={path()}
                  trailing={
                    <SettingsButton
                      label={tr('Use')}
                      accessibilityLabel={tr('Use {path}', { path: path() })}
                      tone="quiet"
                      disabled={owner.disabled()}
                      onPress={() =>
                        owner.useGitBashCandidate({
                          request: owner.action(),
                          executable: path(),
                        })
                      }
                    />
                  }
                />
              )}
            </Each>
            <SettingsInput
              label={tr('Git Bash executable')}
              description={
                (shellEditor()?.basis.gitBashCandidates ?? []).length === 0
                  ? tr('Not detected automatically. Enter the path to bash.exe.')
                  : undefined
              }
              value={shellEditor()?.executable ?? ''}
              change={(text) =>
                owner.editShell({ request: owner.action(), change: { executable: text } })
              }
              disabled={owner.disabled()}
            />
          </If>
        </SettingsSection>
      </If>
      <If when={kind === 'personalization'}>
        <SettingsSection>
          <View style={{ flexDirection: 'row', alignItems: 'center', paddingLeft: 12, gap: 4 }}>
            <Menu
              align="start"
              offset={6}
              margin={8}
              {...dropdownMotionConfig(useResolvedTheme(), 'bottom', 'start')}
              popupStyle={generalFloatingStyle()}
              trigger={
                <Button
                  emphasis="quiet"
                  surface="group"
                  accessibilityLabel={tr('Change avatar')}
                  disabled={owner.disabled()}
                  style={{ padding: 4, minHeight: 0, borderRadius: 24 }}
                  focusStyle={generalFocusStyle()}
                >
                  <ProfileAvatar name={name()} avatar={avatar()} size={40} />
                  <View
                    style={{
                      position: 'absolute',
                      right: 0,
                      bottom: 0,
                      padding: 3,
                      borderRadius: 9,
                      backgroundColor: useResolvedTheme().surfaces.inline.background,
                      pointerEvents: 'none',
                    }}
                  >
                    <Icon
                      name="edit"
                      size={11}
                      color={useResolvedTheme().surfaces.inline.foregrounds.secondary}
                    />
                  </View>
                </Button>
              }
            >
              <Each of={avatarChoices} key={(item) => item.label}>
                {(item) => (
                  <MenuItem
                    accessibilityLabel={tr(item().label)}
                    onSelect={() => owner.editAvatar(owner.action(), item().avatar)}
                    style={{ ...generalMenuRowStyle(), minWidth: 160, gap: 8 }}
                    hoverStyle={{ backgroundColor: useResolvedTheme().states.hover }}
                  >
                    <ProfileAvatar name={name()} avatar={item().avatar} size={24} />
                    <Text
                      style={{
                        ...generalCaptionStyle(),
                        color: useResolvedTheme().surfaces.floating.foregrounds.text,
                        flex: 1,
                      }}
                    >
                      {tr(item().label)}
                    </Text>
                    <If when={item().avatar === avatar()}>
                      <Icon
                        name="check"
                        size={14}
                        color={useResolvedTheme().surfaces.floating.foregrounds.accentText}
                      />
                    </If>
                  </MenuItem>
                )}
              </Each>
            </Menu>
            <View style={{ flex: 1, minWidth: 0 }}>
              <SettingsInput
                label={tr('Display name')}
                value={name()}
                change={(text) => owner.editName(owner.action(), text)}
                disabled={owner.disabled()}
                autoFocus
              />
            </View>
          </View>
        </SettingsSection>
      </If>
      <If when={kind === 'compaction'}>
        <SettingsSection
          trailing={
            <SettingsButton
              label={tr('Use default prompt')}
              accessibilityLabel={tr('Use Host default')}
              tone="quiet"
              disabled={owner.disabled()}
              onPress={inputAction(owner.useDefault, owner.action())}
            />
          }
        >
          <SettingsTextArea
            label={tr('Compaction prompt')}
            value={prompt()}
            lines={16}
            change={(text) => owner.editPrompt(owner.action(), text)}
            disabled={owner.disabled()}
          />
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}

function GlobalInstructionsEditor(props: { owner: GeneralSettingsOwner }) {
  const owner = props.owner;
  const document = owner.globalDocument;
  return (
    <SettingsBody
      footer={
        <SettingsFormFooter
          saveLabel={tr('Save global instructions')}
          canSave={!owner.saveDisabled()}
          busy={owner.busy()}
          save={inputAction(owner.save, owner.action())}
          cancel={inputAction(owner.cancel, owner.action())}
          extra={
            <If when={owner.dirty() || document()?.conflict}>
              <SettingsButton
                label={tr('Reload (discard edits)')}
                tone="quiet"
                disabled={owner.blocked()}
                onPress={inputAction(owner.reloadGlobal, owner.action())}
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
            change={(content) => owner.editGlobal(owner.action(), content)}
            disabled={owner.disabled()}
          />
        </SettingsSection>
      </If>
      <If when={!document() && !owner.loading()}>
        <SettingsProblem retry={inputAction(owner.reloadGlobal, owner.action())} />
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
      {...dropdownMotionConfig(useResolvedTheme(), 'bottom', 'end')}
      popupStyle={{
        ...generalFloatingStyle(),
        minWidth: 88,
        maxHeight: Math.min(280, Math.max(0, windowSize().height - 16)),
      }}
      trigger={
        <View
          style={{
            ...generalInteractiveTransition(),
            ...settingsControlSurfaceStyle(),
            minHeight: terminal ? 16 : 28,
            ...(terminal ? {} : { height: 28 }),
            paddingLeft: terminal ? 0 : 10,
            paddingRight: terminal ? 0 : 8,
            borderRadius: terminal
              ? lookRadius(useResolvedTheme().look, 8)
              : lookRadius(useResolvedTheme().look, PILL),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
          }}
          hoverStyle={settingsControlHoverStyle()}
          activeStyle={settingsControlActiveStyle()}
          focusVisibleStyle={generalFocusStyle()}
          disabledStyle={generalDisabledStyle()}
        >
          <Text
            style={{
              ...generalCaptionStyle(),
              color: useResolvedTheme().surfaces.inline.foregrounds.text,
            }}
          >
            {props.value}
          </Text>
          <Icon
            name="down"
            color={useResolvedTheme().surfaces.inline.foregrounds.muted}
            size={14}
          />
        </View>
      }
      itemClass={`rounded-lg focus:bg-[${useResolvedTheme().states.hover}]`}
      renderItem={(item) => (
        <View style={generalMenuRowStyle()}>
          <Text
            style={{
              ...generalCaptionStyle(),
              color: useResolvedTheme().surfaces.floating.foregrounds.text,
              flex: 1,
            }}
          >
            {item.title}
          </Text>
          <View style={{ width: 16 }}>
            <If when={item.value === props.value}>
              <Icon
                name="check"
                color={useResolvedTheme().surfaces.floating.foregrounds.accentText}
              />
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
      ? extractPreUpdateHighlights(appUpdater.snapshot()?.available, 3, currentLocale()).map(
          (text, index) => ({
            id: `${index}:${text}`,
            text,
          }),
        )
      : [];
  const preUpdateReleaseUrl = () =>
    isPreUpdateStatus() ? extractPreUpdateReleaseUrl(appUpdater.snapshot()?.available) : null;
  const openReleaseNotes = (url: string) => {
    void openReleaseNotesUrl(url);
  };

  return (
    <If when={appUpdater.snapshot() !== null}>
      <SettingsAnchor id="updates">
        <SettingsSection title={tr('Updates')}>
          <SettingsRow
            label={`${appUpdater.snapshot()?.currentVersion ?? ''} · ${channelLabel()}`}
            description={description()}
            detail={
              <If when={!!errorMessage()}>
                <Text
                  style={{
                    ...generalCaptionStyle(),
                    color: resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger'),
                  }}
                >
                  {errorMessage()}
                </Text>
              </If>
            }
            below={
              <>
                <If when={preUpdateHighlights().length > 0}>
                  <View
                    style={{
                      marginTop: 8,
                      paddingHorizontal: 10,
                      paddingVertical: 8,
                      borderRadius: lookRadius(useResolvedTheme().look, 8),
                      backgroundColor: useResolvedTheme().surfaces.group.background,
                      borderWidth: useResolvedTheme().geometry.lineWidth,
                      borderColor: useResolvedTheme().colors.lineSoft,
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
                            ...generalCaptionStyle(),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: useResolvedTheme().surfaces.group.foregrounds.text,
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
                          emphasis="quiet"
                          surface="group"
                          accessibilityLabel={tr('Full release notes')}
                          onPress={() => {
                            const url = preUpdateReleaseUrl();
                            if (url) openReleaseNotes(url);
                          }}
                          style={{
                            minHeight: 22,
                            height: 22,
                            paddingHorizontal: 6,
                            paddingVertical: 0,
                            borderRadius: lookRadius(useResolvedTheme().look, PILL),
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 3,
                            flexShrink: 0,
                          }}
                          focusStyle={generalFocusStyle()}
                        >
                          <Text
                            style={{
                              ...generalCaptionStyle(),
                              color: useResolvedTheme().surfaces.group.foregrounds.accentText,
                            }}
                          >
                            {tr('Full release notes')}
                          </Text>
                          <Icon
                            name="arrow"
                            size={11}
                            color={useResolvedTheme().surfaces.group.foregrounds.accentText}
                          />
                        </Button>
                      </If>
                    </View>
                    <View style={{ gap: 4 }}>
                      <Each of={preUpdateHighlights()} key={(item) => item.id}>
                        {(item) => (
                          <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 6 }}>
                            <Text
                              style={{
                                ...generalCaptionStyle(),
                                color: useResolvedTheme().surfaces.group.foregrounds.muted,
                              }}
                            >
                              ·
                            </Text>
                            <Text
                              style={[
                                {
                                  ...generalCaptionStyle(),
                                  color: useResolvedTheme().surfaces.group.foregrounds.secondary,
                                  flex: 1,
                                  minWidth: 0,
                                },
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
                      emphasis="quiet"
                      surface="group"
                      accessibilityLabel={tr('Full release notes')}
                      onPress={() => {
                        const url = preUpdateReleaseUrl();
                        if (url) openReleaseNotes(url);
                      }}
                      style={{
                        minHeight: 22,
                        height: 22,
                        paddingHorizontal: 6,
                        paddingVertical: 0,
                        borderRadius: lookRadius(useResolvedTheme().look, PILL),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 3,
                      }}
                      focusStyle={generalFocusStyle()}
                    >
                      <Text
                        style={{
                          ...generalCaptionStyle(),
                          color: useResolvedTheme().surfaces.group.foregrounds.accentText,
                        }}
                      >
                        {tr('Full release notes')}
                      </Text>
                      <Icon
                        name="arrow"
                        size={11}
                        color={useResolvedTheme().surfaces.group.foregrounds.accentText}
                      />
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
                  <Text
                    style={{
                      ...generalCaptionStyle(),
                      color: resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger'),
                    }}
                  >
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
                      <Text
                        style={{
                          ...generalCaptionStyle(),
                          color: useResolvedTheme().surfaces.group.foregrounds.muted,
                        }}
                      >
                        :
                      </Text>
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
        <SettingsStepper
          label={tr('Text size')}
          value={String(appearance.fontSize())}
          valueWidth={26}
          decrementLabel={tr('Smaller text')}
          incrementLabel={tr('Larger text')}
          decrementDisabled={appearance.fontSize() <= minTextSize}
          incrementDisabled={appearance.fontSize() >= maxTextSize}
          onDecrement={() => appearance.stepTextSize(-1)}
          onIncrement={() => appearance.stepTextSize(1)}
        />
      </SettingsAnchor>
      <SettingsAnchor id="text-weight">
        <SettingsStepper
          label={tr('Text weight')}
          value={String(appearance.fontWeight())}
          valueWidth={32}
          decrementLabel={tr('Lighter text')}
          incrementLabel={tr('Bolder text')}
          decrementDisabled={appearance.fontWeight() <= minFontWeight}
          incrementDisabled={appearance.fontWeight() >= maxFontWeight}
          onDecrement={() => appearance.stepFontWeight(-1)}
          onIncrement={() => appearance.stepFontWeight(1)}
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
      style={[
        { width: 18, height: 18, tintColor: useResolvedTheme().surfaces.group.foregrounds.text },
        { pointerEvents: 'none' },
      ]}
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
