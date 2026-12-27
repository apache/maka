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

import { cleanup, effect, platform, Scroll, signal, Text, View, windowSize } from 'nsh';
import { Popover } from 'nsh/base';
import type { AgentWorkspaceSelection } from '../../../../packages/plugin-sdk/src/index.js';
import { sameDraftWorkspace } from '../../../../plugins/agent/conversations/ui/draftPermissions';
import { useHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { recentRoleSlugs, type RoleSummary } from './roleSettingsState';
import { useToolbarCompact } from './composerToolbar';
import {
  Button,
  C,
  PILL,
  captionTextStyle,
  composerIconSlot,
  composerToolbarChevronSize,
  composerToolbarControlStyle,
  composerToolbarIconSize,
  controlDisabledStyle,
  dropdownMotionProps,
  floatingStyle,
  fontSizes,
  fontWeights,
  isTouchIdiom,
  lineWidth,
  menuDetailTextStyle,
  menuLabelStyle,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  radius,
  textTooltip,
} from './ui';

function roleReason(role: RoleSummary): string | null {
  switch (role.availability.kind) {
    case 'disabled':
      return tr('Disabled');
    case 'backendUnavailable':
      return tr('Model or runtime unavailable');
    case 'thinkingLevelUnavailable':
      return tr('Reasoning effort unavailable');
    case 'invalidFile':
      return role.availability.message;
    default:
      return null;
  }
}

function backendSummary(role: RoleSummary): string {
  if (!role.backendDisplay) return tr('Follow default');
  return [
    role.backendDisplay.label,
    role.backendDisplay.hostName,
    role.backendDisplay.sourceName,
    role.backendDisplay.thinkingLevel,
  ]
    .filter(Boolean)
    .join(' · ');
}

function permissionSummary(role: RoleSummary): string {
  switch (role.permissions) {
    case 'read_only':
      return tr('Read-only');
    case 'workspace_write':
      return tr('Workspace write');
    default:
      return tr('Inherit');
  }
}

export function RoleSelect(props: {
  workspace(): AgentWorkspaceSelection | null;
  selected(): RoleSummary | null;
  disabled?(): boolean;
  select(role: RoleSummary): void;
  clear(): void;
  createFromCurrent?(): void;
}) {
  const host = useHost();
  const open = signal(false);
  const roles = signal<RoleSummary[]>([]);
  const loading = signal(false);
  const hovered = signal<RoleSummary | null>(null);
  let alive = true;
  let watchHandle: { close(): Promise<void> } | null = null;
  let watchGen = 0;
  let loadedWorkspace: AgentWorkspaceSelection | null | undefined = undefined;

  const sameRoleWorkspace = (
    a: AgentWorkspaceSelection | null | undefined,
    b: AgentWorkspaceSelection | null,
  ) => {
    if (a === undefined) return false;
    if (a === null || b === null) return a === b;
    return sameDraftWorkspace(a, b);
  };

  const stopWatch = () => {
    ++watchGen;
    const handle = watchHandle;
    watchHandle = null;
    if (handle) void handle.close().catch(() => {});
  };

  cleanup(() => {
    alive = false;
    stopWatch();
  });

  effect(() => {
    const ws = props.workspace();
    const isOpen = open();
    stopWatch();
    const workspaceChanged = !sameRoleWorkspace(loadedWorkspace, ws);
    if (workspaceChanged) {
      roles.set([]);
      hovered.set(null);
      loadedWorkspace = undefined;
    }
    if (!isOpen) {
      hovered.set(null);
      loading.set(false);
      return;
    }
    if (workspaceChanged) loading.set(true);
    const gen = ++watchGen;
    const input = ws ? { workspace: ws } : {};
    const applySnapshot = (nextRoles: RoleSummary[]) => {
      if (!alive || gen !== watchGen) return;
      loadedWorkspace = ws;
      roles.set(nextRoles.filter((r) => !r.overridden));
      loading.set(false);
    };
    const clearLoading = () => {
      if (alive && gen === watchGen) loading.set(false);
    };
    if (typeof host.subscribe === 'function') {
      void host
        .subscribe('agent', 'watchRoles', input)
        .then((sub) => {
          if (!alive || gen !== watchGen) {
            void sub.close().catch(() => {});
            return;
          }
          watchHandle = sub;
          const pump = async () => {
            try {
              while (alive && gen === watchGen) {
                const next = await sub.next();
                if (next === null || !alive || gen !== watchGen) break;
                applySnapshot(next.roles);
              }
            } catch {
              // ignore transient watch closure
            } finally {
              clearLoading();
            }
          };
          void pump();
        })
        .catch(() => {
          void host
            .query('agent', 'roles', input)
            .then((view) => applySnapshot(view.roles))
            .catch(() => clearLoading());
        });
    } else {
      void host
        .query('agent', 'roles', input)
        .then((view) => applySnapshot(view.roles))
        .catch(() => clearLoading());
    }
  });

  const visibleRoles = () => roles().filter((r) => r.availability.kind !== 'disabled');
  const recentRoles = () => {
    const order = recentRoleSlugs(host.rootId);
    const map = new Map(visibleRoles().map((r) => [r.slug, r]));
    return order
      .map((slug) => map.get(slug))
      .filter((r): r is RoleSummary => Boolean(r && r.availability.kind === 'available'));
  };
  const recentSet = () => new Set(recentRoles().map((r) => r.slug));
  const otherRoles = () => {
    const recent = recentSet();
    return visibleRoles().filter((r) => !recent.has(r.slug));
  };
  const previewRole = () => hovered() ?? props.selected() ?? visibleRoles()[0] ?? null;
  const widePreview = () => windowSize().width >= 680;
  const showPreview = () => widePreview() && Boolean(previewRole());
  const current = () => props.selected();
  const iconOnly = () => useToolbarCompact();
  const maxPopupHeight = () => Math.min(380, Math.max(0, windowSize().height - 32));
  const previewMinHeight = () => Math.min(218, Math.max(0, maxPopupHeight() - 8 - lineWidth() * 2));

  const renderRoleRow = (role: RoleSummary) => {
    const unavailable = role.availability.kind !== 'available';
    const isSelected = current()?.slug === role.slug && current()?.location === role.location;
    const reason = roleReason(role);
    return (
      <Button
        accessibilityLabel={role.name}
        disabled={unavailable}
        selected={isSelected}
        onMouseEnter={() => hovered.set(role)}
        onPress={() => {
          props.select(role);
          open.set(false);
        }}
        style={{
          ...menuRowStyle(),
          minHeight: platform.idiom === 'terminal' ? 16 : isTouchIdiom() ? 36 : 30,
          paddingVertical: platform.idiom === 'terminal' ? 0 : 4,
          borderRadius: radius(8),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
        }}
        focusVisibleStyle={menuRowHoverStyle()}
        disabledStyle={controlDisabledStyle}
      >
        <Icon
          name="bot"
          size={14}
          color={unavailable ? C.muted : isSelected ? C.accentText : C.secondary}
        />
        <View style={{ flex: 1, minWidth: 0 }}>
          <Text
            style={[
              {
                ...captionTextStyle,
                color: unavailable ? C.muted : C.text,
                fontWeight: isSelected ? fontWeights.medium : fontWeights.regular,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {role.name}
          </Text>
          <If when={!!reason}>
            <Text
              style={[
                { fontSize: fontSizes.caption, lineHeight: 15, color: C.warning },
                { numberOfLines: 1 },
              ]}
            >
              {reason!}
            </Text>
          </If>
        </View>
        <If when={isSelected}>
          <Icon name="check" size={14} color={C.accentText} />
        </If>
      </Button>
    );
  };

  return (
    <Popover
      open={open() && !props.disabled?.()}
      onOpenChange={({ open: next }) => {
        if (!props.disabled?.()) {
          open.set(next);
        }
      }}
      placement="top"
      align="end"
      offset={8}
      margin={8}
      {...dropdownMotionProps('top', 'end')}
      style={{
        minWidth: 0,
        flexShrink: iconOnly() ? 0 : 1,
        maxWidth: '100%',
        alignItems: 'flex-end',
      }}
      popupStyle={{
        ...floatingStyle(),
        width: Math.min(showPreview() ? 520 : 280, Math.max(0, windowSize().width - 16)),
        maxHeight: maxPopupHeight(),
      }}
      trigger={
        <Button
          accessibilityLabel={current() ? `${tr('Role')}: ${current()!.name}` : tr('Role')}
          tooltip={textTooltip(() =>
            open()
              ? undefined
              : current()
                ? `${tr('Role')}: ${current()!.name} · ${backendSummary(current()!)}`
                : tr('Choose a role'),
          )}
          disabled={props.disabled?.()}
          style={
            iconOnly()
              ? { ...composerIconSlot, borderRadius: radius(PILL) }
              : {
                  ...composerToolbarControlStyle(),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                  maxWidth: 180,
                }
          }
          disabledStyle={controlDisabledStyle}
        >
          <Icon
            name="bot"
            size={composerToolbarIconSize}
            color={current() ? C.accentText : C.muted}
          />
          <If when={!iconOnly()}>
            <Text
              style={[
                {
                  ...captionTextStyle,
                  color: current() ? C.text : C.muted,
                  flexShrink: 1,
                  minWidth: 0,
                },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {current() ? current()!.name : tr('Role')}
            </Text>
          </If>
          <If when={!iconOnly()}>
            <Icon name="down" size={composerToolbarChevronSize} color={C.muted} />
          </If>
        </Button>
      }
    >
      <View style={{ flexDirection: 'row', gap: 4, minHeight: 0, flexShrink: 1 }}>
        <View style={{ flex: 1, minWidth: 0, minHeight: 0 }}>
          <Scroll style={{ flexGrow: 1, flexShrink: 1, minHeight: 0 }}>
            <View style={{ gap: 2 }}>
              <If when={!!current()}>
                <Button
                  accessibilityLabel={tr('No role')}
                  onPress={() => {
                    props.clear();
                    open.set(false);
                  }}
                  style={{
                    ...menuRowStyle(),
                    minHeight: platform.idiom === 'terminal' ? 16 : isTouchIdiom() ? 36 : 30,
                    paddingVertical: platform.idiom === 'terminal' ? 0 : 4,
                    borderRadius: radius(8),
                  }}
                  focusVisibleStyle={menuRowHoverStyle()}
                >
                  <Text
                    style={[
                      {
                        fontSize: fontSizes.small,
                        lineHeight: platform.idiom === 'terminal' ? 16 : 18,
                        color: C.secondary,
                        flex: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {tr('None (keep settings)')}
                  </Text>
                </Button>
                <View style={[menuSeparatorStyle(), { pointerEvents: 'none' }]} />
              </If>

              <If when={recentRoles().length > 0}>
                <Text style={menuLabelStyle()}>{tr('Recently used')}</Text>
                <Each of={recentRoles()} key={(r) => `recent:${r.location}:${r.slug}`}>
                  {(r) => renderRoleRow(r())}
                </Each>
                <If when={otherRoles().length > 0}>
                  <View style={[menuSeparatorStyle(), { pointerEvents: 'none' }]} />
                </If>
              </If>

              <Each of={otherRoles()} key={(r) => `${r.location}:${r.slug}`}>
                {(r) => renderRoleRow(r())}
              </Each>

              <If when={visibleRoles().length === 0}>
                <Text
                  style={{
                    ...menuDetailTextStyle,
                    color: C.muted,
                    paddingHorizontal: 8,
                    paddingVertical: 10,
                  }}
                >
                  {loading() ? tr('Loading…') : tr('No roles yet.')}
                </Text>
              </If>
            </View>
          </Scroll>
          <If when={props.createFromCurrent}>
            <View style={[menuSeparatorStyle(), { pointerEvents: 'none' }]} />
            <Button
              accessibilityLabel={tr('New role from current settings')}
              onPress={() => {
                open.set(false);
                props.createFromCurrent?.();
              }}
              style={{
                ...menuRowStyle(),
                minHeight: platform.idiom === 'terminal' ? 16 : isTouchIdiom() ? 36 : 30,
                paddingVertical: platform.idiom === 'terminal' ? 0 : 4,
                borderRadius: radius(8),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
              }}
              focusVisibleStyle={menuRowHoverStyle()}
            >
              <Icon name="plus" size={13} color={C.muted} />
              <Text
                style={[
                  {
                    fontSize: fontSizes.small,
                    lineHeight: platform.idiom === 'terminal' ? 16 : 18,
                    color: C.secondary,
                    flex: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {tr('New role from current settings')}
              </Text>
            </Button>
          </If>
        </View>

        <If when={showPreview()}>
          <View
            style={{
              width: lineWidth(),
              backgroundColor: C.lineSoft,
              marginVertical: 4,
              pointerEvents: 'none',
            }}
          />
          <View
            style={{
              position: 'relative',
              width: 224,
              flexShrink: 0,
              minHeight: previewMinHeight(),
              ...(platform.idiom === 'terminal'
                ? {}
                : { backgroundColor: C.card, borderRadius: radius(8) }),
            }}
          >
            <Each of={previewRole() ? [previewRole()!] : []} key={(r) => `${r.location}:${r.slug}`}>
              {(r) => (
                <Scroll style={{ position: 'absolute', top: 0, right: 0, bottom: 0, left: 0 }}>
                  <View style={{ padding: 10, gap: 6 }}>
                    <View style={{ gap: 2 }}>
                      <Text
                        style={{
                          ...captionTextStyle,
                          fontWeight: fontWeights.medium,
                          color: C.text,
                        }}
                      >
                        {r().name}
                      </Text>
                      <Text style={{ fontSize: fontSizes.caption, lineHeight: 15, color: C.muted }}>
                        @{r().slug} · {r().scope === 'project' ? tr('Project') : tr('Personal')}
                      </Text>
                    </View>
                    <If when={!!r().description}>
                      <Text
                        style={{
                          fontSize: fontSizes.small,
                          lineHeight: 17,
                          color: C.secondary,
                        }}
                      >
                        {r().description}
                      </Text>
                    </If>
                    <View
                      style={{
                        gap: 4,
                        paddingTop: 6,
                        borderTopWidth: lineWidth(),
                        borderTopColor: C.lineSoft,
                      }}
                    >
                      <View style={{ gap: 1 }}>
                        <Text style={{ fontSize: fontSizes.micro, lineHeight: 14, color: C.muted }}>
                          {tr('Model')}
                        </Text>
                        <Text
                          style={{
                            fontSize: fontSizes.caption,
                            lineHeight: 15,
                            color: C.secondary,
                          }}
                        >
                          {backendSummary(r())}
                        </Text>
                      </View>
                      <View style={{ gap: 1 }}>
                        <Text style={{ fontSize: fontSizes.micro, lineHeight: 14, color: C.muted }}>
                          {tr('Permissions')}
                        </Text>
                        <Text
                          style={{
                            fontSize: fontSizes.caption,
                            lineHeight: 15,
                            color: C.secondary,
                          }}
                        >
                          {permissionSummary(r())}
                        </Text>
                      </View>
                      <View style={{ gap: 1 }}>
                        <Text style={{ fontSize: fontSizes.micro, lineHeight: 14, color: C.muted }}>
                          {tr('Workspace')}
                        </Text>
                        <Text
                          style={{
                            fontSize: fontSizes.caption,
                            lineHeight: 15,
                            color: C.secondary,
                          }}
                        >
                          {r().workspace === 'worktree' ? tr('Worktree') : tr('Same directory')}
                        </Text>
                      </View>
                      <If when={(r().skills?.length ?? 0) > 0}>
                        <View style={{ gap: 1 }}>
                          <Text
                            style={{ fontSize: fontSizes.micro, lineHeight: 14, color: C.muted }}
                          >
                            {tr('Skills')}
                          </Text>
                          <Text
                            style={{
                              fontSize: fontSizes.caption,
                              lineHeight: 15,
                              color: C.secondary,
                            }}
                          >
                            {(r().skills ?? []).join(', ')}
                          </Text>
                        </View>
                      </If>
                    </View>
                  </View>
                </Scroll>
              )}
            </Each>
          </View>
        </If>
      </View>
    </Popover>
  );
}
