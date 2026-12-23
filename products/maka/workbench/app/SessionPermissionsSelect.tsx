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

import { Button, dropdownMotionProps, PILL, radius, textTooltip } from './ui';
import { inputAction, platform, Scroll, signal, Text, View } from 'nsh';
import { Popover } from 'nsh/base';
import { windowSize } from 'nsh';
import type {
  AgentSession,
  AgentWorkspaceAccess,
} from '../../../../packages/plugin-sdk/src/index.js';
import type {
  ComposerPermissions as SessionPermissions,
  PendingComposerPermissions,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { ChoiceIndicator } from './ChoiceIndicator';
import { useToolbarCompact } from './composerToolbar';
import { delayed } from './delayed';
import { Icon } from './Icon';
import { displayText, tr } from './locale';
import {
  C,
  captionTextStyle,
  composerIconSlot,
  composerToolbarChevronSize,
  composerToolbarControlStyle,
  composerToolbarIconSize,
  controlDisabledStyle,
  floatingStyle,
  fontSizes,
  fontWeights,
  menuRowHoverStyle,
  menuRowStyle,
} from './ui';

const hairlineSeparatorStyle = () => ({
  height: 1,
  backgroundColor: C.lineSoft,
  marginVertical: 4,
  marginHorizontal: 6,
});
const sectionLabelStyle = () => ({
  fontSize: fontSizes.caption,
  lineHeight: 16,
  fontWeight: fontWeights.medium,
  color: C.muted,
  paddingHorizontal: 8,
  paddingTop: 6,
  paddingBottom: 2,
});
const optionRowStyle = () => ({
  ...menuRowStyle(),
  alignItems: 'flex-start' as const,
  paddingVertical: platform.idiom === 'terminal' ? 8 : 6,
  borderRadius: radius(8),
});
const optionDescStyle = {
  fontSize: fontSizes.caption,
  lineHeight: platform.idiom === 'terminal' ? 16 : 15,
};

const accessChoices: AgentWorkspaceAccess[] = [
  'read_only',
  'workspace_write',
  'danger_full_access',
];
export const accessLabel = (access: AgentWorkspaceAccess) =>
  ({
    read_only: tr('Read only'),
    workspace_write: tr('Workspace write'),
    danger_full_access: tr('Full access'),
  })[access];
const accessDetail = (access: AgentWorkspaceAccess) =>
  ({
    read_only: tr('Read files without changing the workspace.'),
    workspace_write: tr('Read and write within the workspace.'),
    danger_full_access: tr('No sandbox; reads and writes any file.'),
  })[access];
const accessIcon = {
  read_only: 'readOnly',
  workspace_write: 'workspaceWrite',
  danger_full_access: 'sandboxOff',
} as const satisfies Record<AgentWorkspaceAccess, string>;

type MenuSnapshot = {
  session: AgentSession | null;
  host: ReturnType<PendingComposerPermissions['host']> | null;
  permissions: { access: AgentWorkspaceAccess | null; requestPermissions: boolean | null };
};
type PermissionChange =
  | { kind: 'access'; value: AgentWorkspaceAccess }
  | { kind: 'requests'; value: boolean }
  | { kind: 'host'; name: 'desktop' | 'browser'; value: boolean };
type MenuOwner = {
  pending(): boolean;
  error(): string;
  snapshot(): MenuSnapshot | null;
  select(input: { snapshot: MenuSnapshot; change: PermissionChange }): void;
};

export function SessionPermissionsSelect(props: {
  owner: SessionPermissions | null;
  pending?: PendingComposerPermissions | null;
}) {
  const iconOnly = () =>
    useToolbarCompact() &&
    (props.pending !== null && props.pending !== undefined
      ? true
      : props.owner?.snapshot()?.permissions.access !== undefined);
  return (
    <View style={{ minWidth: 0, flexShrink: iconOnly() ? 0 : 1 }}>
      <If when={props.owner === null && !props.pending}>
        <Button
          disabled
          accessibilityLabel={tr('Sandbox and approvals')}
          tooltip={textTooltip(() => tr('Choose a conversation to change sandbox settings.'))}
          style={composerToolbarControlStyle()}
          disabledStyle={controlDisabledStyle}
        >
          <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Sandbox')}</Text>
        </Button>
      </If>
      <Each<SessionPermissions>
        of={props.owner ? [props.owner] : []}
        key={(owner: SessionPermissions) => owner.sessionId}
      >
        {(item) => {
          const owner = item();
          const menu: MenuOwner = {
            pending: owner.pending,
            error: owner.error,
            snapshot: () => {
              const session = owner.snapshot();
              return session
                ? {
                    session,
                    permissions: session.permissions,
                    host: session.kind === 'agent' ? session : null,
                  }
                : null;
            },
            select: ({ snapshot, change }) => {
              const session = owner.snapshot() ?? snapshot.session;
              if (!session) return;
              if (change.kind === 'host') {
                void owner.select({ session, settings: session.permissions, capability: change });
                return;
              }
              const settings =
                change.kind === 'access'
                  ? { ...session.permissions, access: change.value }
                  : { ...session.permissions, requestPermissions: change.value };
              void owner.select({ session, settings });
            },
          };
          return <PermissionsMenu owner={menu} />;
        }}
      </Each>
      <Each<PendingComposerPermissions>
        of={props.pending ? [props.pending] : []}
        key={(owner) => owner.id}
      >
        {(item) => {
          const owner = item();
          const menu: MenuOwner = {
            pending: owner.pending,
            error: () => '',
            snapshot: () => ({
              session: null,
              host: owner.host(),
              permissions: {
                access: owner.access(),
                requestPermissions: owner.requestPermissions(),
              },
            }),
            select: ({ snapshot, change }) => {
              if (
                snapshot.permissions.access !== owner.access() ||
                snapshot.permissions.requestPermissions !== owner.requestPermissions()
              )
                return;
              if (change.kind === 'access') owner.selectAccess(change.value);
              else if (change.kind === 'requests') owner.selectRequests(change.value);
              else owner.selectHost(change.name, change.value);
            },
          };
          return <PermissionsMenu owner={menu} />;
        }}
      </Each>
    </View>
  );
}

function PermissionsMenu(props: { owner: MenuOwner }) {
  const owner = props.owner;
  const open = signal(false);
  // A save that settles quickly keeps the menu as it is. Choices made while
  // it is pending are ignored by `select`, so only the look waits.
  const saving = delayed(owner.pending);
  const disabled = () => saving() || owner.snapshot() === null;
  const asking = () => owner.snapshot()?.permissions.requestPermissions === true;
  // A new draft inherits the Host's setting until the user picks one.
  const inherited = () => owner.snapshot()?.permissions.requestPermissions === null;
  const changeOpen = (next: boolean) => {
    if (!owner.pending()) open.set(next);
  };
  const access = () => owner.snapshot()?.permissions.access ?? null;
  const tone = () => (access() === 'danger_full_access' ? C.warning : C.secondary);
  const iconOnly = () => useToolbarCompact() && access() !== null;
  return (
    <Popover
      open={open()}
      onOpenChange={({ open }) => changeOpen(open)}
      closeOnEscape={!owner.pending()}
      closeOnPressOutside={!owner.pending()}
      placement="top"
      align="start"
      offset={8}
      margin={8}
      {...dropdownMotionProps('top', 'start')}
      style={{ minWidth: 0, flexShrink: iconOnly() ? 0 : 1, maxWidth: '100%' }}
      popupStyle={{
        ...floatingStyle(),
        width: 340,
        maxHeight: Math.max(0, windowSize().height - 16),
      }}
      trigger={
        <Button
          disabled={disabled()}
          accessibilityLabel={tr('Sandbox and approvals')}
          // The open menu names itself; its trigger's tooltip would cover the menu.
          tooltip={textTooltip(() =>
            open()
              ? undefined
              : owner.snapshot()
                ? access()
                  ? `${accessLabel(access()!)} · ${tr('Sandbox and approvals')}`
                  : tr('Sandbox and approvals')
                : tr('Loading sandbox settings…'),
          )}
          style={
            iconOnly()
              ? { ...composerIconSlot, borderRadius: radius(PILL) }
              : {
                  ...composerToolbarControlStyle(),
                  maxWidth: '100%',
                  minWidth: 0,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                }
          }
          disabledStyle={controlDisabledStyle}
        >
          <If when={access()}>
            <Icon name={accessIcon[access()!]} size={composerToolbarIconSize} color={tone()} />
          </If>
          <If when={!iconOnly()}>
            <Text
              style={[
                { ...captionTextStyle, color: tone(), minWidth: 0, flexShrink: 1 },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {access() ? accessLabel(access()!) : tr('Sandbox')}
            </Text>
          </If>
          <If when={!iconOnly()}>
            <Icon name="down" size={composerToolbarChevronSize} color={C.muted} />
          </If>
        </Button>
      }
    >
      <If when={owner.snapshot() !== null}>
        <Scroll style={{ minHeight: 0, flexShrink: 1 }}>
          <View style={{ gap: 1 }}>
            <Text style={sectionLabelStyle()}>{tr('Sandbox')}</Text>
            <Each<AgentWorkspaceAccess>
              of={accessChoices}
              key={(access: AgentWorkspaceAccess) => access}
            >
              {(access) => {
                const checked = () => owner.snapshot()?.permissions.access === access();
                const tone = () => (access() === 'danger_full_access' ? C.warning : undefined);
                return (
                  <Button
                    disabled={disabled()}
                    selected={checked()}
                    accessibilityLabel={
                      access() === 'danger_full_access'
                        ? tr('Full access · Sandbox off')
                        : accessLabel(access())
                    }
                    onPress={inputAction(owner.select, {
                      snapshot: owner.snapshot()!,
                      change: { kind: 'access', value: access() },
                    })}
                    style={optionRowStyle()}
                    focusVisibleStyle={menuRowHoverStyle()}
                    disabledStyle={controlDisabledStyle}
                  >
                    <View style={{ paddingTop: platform.idiom === 'terminal' ? 0 : 2 }}>
                      <Icon
                        name={accessIcon[access()]}
                        size={14}
                        color={tone() ?? (checked() ? C.accentText : C.secondary)}
                      />
                    </View>
                    <View style={[{ flex: 1, minWidth: 0, gap: 1 }, { pointerEvents: 'none' }]}>
                      <Text
                        style={{
                          fontSize: fontSizes.small,
                          lineHeight: platform.idiom === 'terminal' ? 16 : 18,
                          fontWeight: fontWeights.medium,
                          color: tone() ?? C.text,
                        }}
                      >
                        {accessLabel(access())}
                      </Text>
                      <Text style={{ ...optionDescStyle, color: tone() ?? C.muted }}>
                        {accessDetail(access())}
                      </Text>
                    </View>
                    <View
                      style={{
                        width: 16,
                        paddingTop: platform.idiom === 'terminal' ? 0 : 2,
                        alignItems: 'center',
                      }}
                    >
                      <If when={checked()}>
                        <Icon name="check" size={14} color={C.accentText} />
                      </If>
                    </View>
                  </Button>
                );
              }}
            </Each>
            <View style={[hairlineSeparatorStyle(), { pointerEvents: 'none' }]} />
            <Button
              disabled={disabled()}
              selected={asking()}
              accessibilityLabel={tr('{label}: {state}', {
                label: tr('Ask for approval'),
                state: inherited() ? tr('Default') : asking() ? tr('On') : tr('Off'),
              })}
              onPress={inputAction(owner.select, {
                snapshot: owner.snapshot()!,
                change: { kind: 'requests', value: !asking() },
              })}
              style={optionRowStyle()}
              focusVisibleStyle={menuRowHoverStyle()}
              disabledStyle={controlDisabledStyle}
            >
              <View style={{ paddingTop: platform.idiom === 'terminal' ? 0 : 2 }}>
                <Icon name="approval" size={14} color={C.secondary} />
              </View>
              <View style={[{ flex: 1, minWidth: 0, gap: 1 }, { pointerEvents: 'none' }]}>
                <Text
                  style={{
                    fontSize: fontSizes.small,
                    lineHeight: platform.idiom === 'terminal' ? 16 : 18,
                    fontWeight: fontWeights.medium,
                    color: C.text,
                  }}
                >
                  {tr('Ask for approval')}
                </Text>
                <Text style={{ ...optionDescStyle, color: C.muted }}>
                  {displayText({
                    fallback: 'Allow requests for additional workspace permissions.',
                    translations: {
                      'zh-CN': '允许申请额外的工作区权限。',
                      'zh-TW': '允許申請額外的工作區權限。',
                    },
                  })}
                </Text>
              </View>
              <View style={{ paddingTop: platform.idiom === 'terminal' ? 0 : 2 }}>
                <If
                  when={inherited()}
                  else={<ChoiceIndicator kind="switch" checked={asking()} disabled={disabled()} />}
                >
                  <Text style={{ ...optionDescStyle, color: C.muted }}>{tr('Default')}</Text>
                </If>
              </View>
            </Button>
            <If when={owner.snapshot()?.host}>
              <View style={[hairlineSeparatorStyle(), { pointerEvents: 'none' }]} />
              <Each<'desktop' | 'browser'> of={['desktop', 'browser']} key={(name) => name}>
                {(name) => {
                  const checked = () => owner.snapshot()?.host?.hostCapabilities?.[name()] === true;
                  const locked = () =>
                    disabled() ||
                    access() === 'read_only' ||
                    owner.snapshot()?.host?.hostCapabilityCeiling?.[name()] === false;
                  const label = () =>
                    name() === 'desktop'
                      ? displayText({
                          fallback: 'Desktop',
                          translations: { 'zh-CN': '桌面', 'zh-TW': '桌面' },
                        })
                      : displayText({
                          fallback: 'Browser',
                          translations: {
                            'zh-CN': '浏览器',
                            'zh-TW': '瀏覽器',
                          },
                        });
                  return (
                    <Button
                      selected={checked()}
                      disabled={locked()}
                      accessibilityLabel={tr('{label}: {state}', {
                        label: label(),
                        state: checked() ? tr('On') : tr('Off'),
                      })}
                      onPress={inputAction(owner.select, {
                        snapshot: owner.snapshot()!,
                        change: {
                          kind: 'host',
                          name: name(),
                          value: !checked(),
                        },
                      })}
                      style={optionRowStyle()}
                      focusVisibleStyle={menuRowHoverStyle()}
                      disabledStyle={controlDisabledStyle}
                    >
                      <View style={[{ flex: 1, minWidth: 0, gap: 1 }, { pointerEvents: 'none' }]}>
                        <Text
                          style={{
                            fontSize: fontSizes.small,
                            lineHeight: platform.idiom === 'terminal' ? 16 : 18,
                            fontWeight: fontWeights.medium,
                            color: C.text,
                          }}
                        >
                          {label()}
                        </Text>
                        <Text style={{ ...optionDescStyle, color: C.muted }}>
                          {name() === 'desktop'
                            ? displayText({
                                fallback:
                                  'Can control apps outside the workspace on this computer.',
                                translations: {
                                  'zh-CN': '可操作这台电脑上工作区以外的应用。',
                                  'zh-TW': '可操作這台電腦上工作區以外的應用程式。',
                                },
                              })
                            : displayText({
                                fallback: 'Can control browser tabs on approved sites.',
                                translations: {
                                  'zh-CN': '可在获准的网站上操作浏览器标签页。',
                                  'zh-TW': '可在已授權的網站操作瀏覽器分頁。',
                                },
                              })}
                        </Text>
                      </View>
                      <View style={{ paddingTop: platform.idiom === 'terminal' ? 0 : 2 }}>
                        <ChoiceIndicator kind="switch" checked={checked()} disabled={locked()} />
                      </View>
                    </Button>
                  );
                }}
              </Each>
            </If>
            <Text style={noteStyle()}>
              {owner.snapshot()?.session
                ? tr('Applies to this conversation; changing the sandbox clears earlier approvals.')
                : tr('New conversations also start with this sandbox.')}
            </Text>
            <If when={saving()}>
              <Text style={noteStyle()}>{tr('Saving sandbox settings…')}</Text>
            </If>
            <If when={owner.error()}>
              <Text style={[{ ...noteStyle(), color: C.danger }, { userSelect: 'text' }]}>
                {owner.error()}
              </Text>
            </If>
          </View>
        </Scroll>
      </If>
    </Popover>
  );
}

const noteStyle = () => ({
  fontSize: fontSizes.caption,
  lineHeight: platform.idiom === 'terminal' ? 16 : 15,
  color: C.muted,
  paddingHorizontal: 8,
  paddingTop: 4,
  paddingBottom: 6,
});
