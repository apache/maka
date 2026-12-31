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
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  dropdownMotionConfig,
  lookRadius,
  resolveButtonRecipe,
  resolveComposerToolbarControlStyle,
  resolveFloatingSurfaceStyle,
  resolveMenuDetailTextStyle,
  resolveMenuLabelStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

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
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const current = () => props.selected();
  const iconOnly = () => useToolbarCompact();
  const maxPopupHeight = () => Math.min(380, Math.max(0, windowSize().height - 32));
  const previewMinHeight = () =>
    Math.min(218, Math.max(0, maxPopupHeight() - 8 - theme().geometry.lineWidth * 2));
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const toolbarIconSize = () => (theme().terminal || shared.isTouchIdiom() ? 16 : 14);
  const toolbarChevronSize = () => (theme().terminal ? 16 : 12);
  const iconSlotSize = () => (theme().terminal ? 32 : shared.isTouchIdiom() ? 34 : 28);
  const triggerBackdrops = () => {
    const t = theme();
    const sheetBg = t.surfaces.sheet.background;
    const panelBg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'sheet' });
    return [
      sheetBg,
      resolveOpaqueLayer(btn.hoverBackgroundColor, sheetBg),
      resolveOpaqueLayer(btn.pressBackgroundColor, sheetBg),
      panelBg,
      resolveOpaqueLayer(t.surfaces.panel.states.hover, panelBg),
      resolveOpaqueLayer(t.surfaces.panel.states.press, panelBg),
    ];
  };
  const triggerFg = (role: 'text' | 'muted' | 'accentText') => {
    const t = theme();
    return resolveReadableToneAcross(t.colors[role], triggerBackdrops(), t);
  };
  const menuRowFg = (
    role: 'text' | 'secondary' | 'muted' | 'accentText' | 'warning',
    selected: boolean,
  ) => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const btn = resolveButtonRecipe(t, {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'floating',
      selected,
    });
    const base = role === 'warning' ? t.colors.warning : t.surfaces.floating.foregrounds[role];
    return resolveReadableToneAcross(
      base,
      [
        resolveOpaqueLayer(btn.backgroundColor, bg),
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const floatingFg = (role: 'text' | 'secondary' | 'muted') => {
    const t = theme();
    return resolveReadableToneForeground(
      t.surfaces.floating.foregrounds[role],
      t.surfaces.floating.background,
      t,
    );
  };
  const triggerTooltip = () =>
    open()
      ? undefined
      : current()
        ? `${tr('Role')}: ${current()!.name} · ${backendSummary(current()!)}`
        : tr('Choose a role');

  const renderRoleRow = (role: RoleSummary) => {
    const unavailable = role.availability.kind !== 'available';
    const isSelected = current()?.slug === role.slug && current()?.location === role.location;
    const reason = roleReason(role);
    return (
      <Button
        emphasis="quiet"
        size="sm"
        surface="floating"
        accessibilityLabel={role.name}
        disabled={unavailable}
        selected={isSelected}
        onMouseEnter={() => hovered.set(role)}
        onPress={() => {
          props.select(role);
          open.set(false);
        }}
        style={{
          ...resolveMenuRowStyle(theme()),
          minHeight: theme().terminal ? 16 : shared.isTouchIdiom() ? 36 : 30,
          paddingVertical: theme().terminal ? 0 : 4,
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
        }}
        focusVisibleStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
      >
        <Icon
          name="bot"
          size={14}
          color={
            unavailable
              ? menuRowFg('muted', isSelected)
              : isSelected
                ? menuRowFg('accentText', true)
                : menuRowFg('secondary', false)
          }
        />
        <View style={{ flex: 1, minWidth: 0 }}>
          <Text
            style={[
              {
                ...captionStyle(),
                color: unavailable ? menuRowFg('muted', isSelected) : menuRowFg('text', isSelected),
                fontWeight: isSelected ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {role.name}
          </Text>
          <If when={!!reason}>
            <Text
              style={[
                {
                  fontSize: FONT_SIZES.caption,
                  lineHeight: 15,
                  color: menuRowFg('warning', isSelected),
                },
                { numberOfLines: 1 },
              ]}
            >
              {reason!}
            </Text>
          </If>
        </View>
        <If when={isSelected}>
          <Icon name="check" size={14} color={menuRowFg('accentText', true)} />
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
      {...dropdownMotionConfig(theme(), 'top', 'end')}
      style={{
        minWidth: 0,
        flexShrink: iconOnly() ? 0 : 1,
        maxWidth: '100%',
        alignItems: 'flex-end',
      }}
      popupStyle={{
        ...resolveFloatingSurfaceStyle(theme()),
        width: Math.min(showPreview() ? 520 : 280, Math.max(0, windowSize().width - 16)),
        maxHeight: maxPopupHeight(),
      }}
      trigger={
        <Button
          emphasis="quiet"
          size="sm"
          surface="sheet"
          accessibilityLabel={current() ? `${tr('Role')}: ${current()!.name}` : tr('Role')}
          tooltip={<Tooltip content={triggerTooltip()} />}
          disabled={props.disabled?.()}
          style={
            iconOnly()
              ? {
                  width: iconSlotSize(),
                  height: iconSlotSize(),
                  minHeight: iconSlotSize(),
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  flexShrink: 0,
                  alignItems: 'center',
                  justifyContent: 'center',
                  borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
                }
              : {
                  ...resolveComposerToolbarControlStyle(theme(), { touch: shared.isTouchIdiom() }),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                  maxWidth: 180,
                }
          }
        >
          <Icon
            name="bot"
            size={toolbarIconSize()}
            color={current() ? triggerFg('accentText') : triggerFg('muted')}
          />
          <If when={!iconOnly()}>
            <Text
              style={[
                {
                  ...captionStyle(),
                  color: current() ? triggerFg('text') : triggerFg('muted'),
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
            <Icon name="down" size={toolbarChevronSize()} color={triggerFg('muted')} />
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
                  emphasis="quiet"
                  size="sm"
                  surface="floating"
                  accessibilityLabel={tr('No role')}
                  onPress={() => {
                    props.clear();
                    open.set(false);
                  }}
                  style={{
                    ...resolveMenuRowStyle(theme()),
                    minHeight: theme().terminal ? 16 : shared.isTouchIdiom() ? 36 : 30,
                    paddingVertical: theme().terminal ? 0 : 4,
                    borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                  }}
                  focusVisibleStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                >
                  <Text
                    style={[
                      {
                        fontSize: FONT_SIZES.small,
                        lineHeight: theme().terminal ? 16 : 18,
                        color: menuRowFg('secondary', false),
                        flex: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {tr('None (keep settings)')}
                  </Text>
                </Button>
                <View style={[resolveMenuSeparatorStyle(theme()), { pointerEvents: 'none' }]} />
              </If>

              <If when={recentRoles().length > 0}>
                <Text style={resolveMenuLabelStyle(theme())}>{tr('Recently used')}</Text>
                <Each of={recentRoles()} key={(r) => `recent:${r.location}:${r.slug}`}>
                  {(r) => renderRoleRow(r())}
                </Each>
                <If when={otherRoles().length > 0}>
                  <View style={[resolveMenuSeparatorStyle(theme()), { pointerEvents: 'none' }]} />
                </If>
              </If>

              <Each of={otherRoles()} key={(r) => `${r.location}:${r.slug}`}>
                {(r) => renderRoleRow(r())}
              </Each>

              <If when={visibleRoles().length === 0}>
                <Text
                  style={{
                    ...resolveMenuDetailTextStyle(theme()),
                    color: floatingFg('muted'),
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
            <View style={[resolveMenuSeparatorStyle(theme()), { pointerEvents: 'none' }]} />
            <Button
              emphasis="quiet"
              size="sm"
              surface="floating"
              accessibilityLabel={tr('New role from current settings')}
              onPress={() => {
                open.set(false);
                props.createFromCurrent?.();
              }}
              style={{
                ...resolveMenuRowStyle(theme()),
                minHeight: theme().terminal ? 16 : shared.isTouchIdiom() ? 36 : 30,
                paddingVertical: theme().terminal ? 0 : 4,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
              }}
              focusVisibleStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
            >
              <Icon name="plus" size={13} color={menuRowFg('muted', false)} />
              <Text
                style={[
                  {
                    fontSize: FONT_SIZES.small,
                    lineHeight: theme().terminal ? 16 : 18,
                    color: menuRowFg('secondary', false),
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
              width: theme().geometry.lineWidth,
              backgroundColor: theme().colors.lineSoft,
              marginVertical: 4,
              pointerEvents: 'none',
            }}
          />
          <View
            style={{
              position: 'relative',
              width: 232,
              minHeight: previewMinHeight(),
              flexShrink: 0,
            }}
          >
            <Each of={previewRole() ? [previewRole()!] : []} key={(r) => `${r.location}:${r.slug}`}>
              {(r) => (
                <Scroll style={{ position: 'absolute', top: 0, right: 0, bottom: 0, left: 0 }}>
                  <View style={{ padding: 10, gap: 6 }}>
                    <View style={{ gap: 2 }}>
                      <Text
                        style={{
                          ...captionStyle(),
                          fontWeight: FONT_WEIGHTS.medium,
                          color: floatingFg('text'),
                        }}
                      >
                        {r().name}
                      </Text>
                      <Text
                        style={{
                          fontSize: FONT_SIZES.caption,
                          lineHeight: 15,
                          color: floatingFg('muted'),
                        }}
                      >
                        @{r().slug} · {r().scope === 'project' ? tr('Project') : tr('Personal')}
                      </Text>
                    </View>
                    <If when={!!r().description}>
                      <Text
                        style={{
                          fontSize: FONT_SIZES.small,
                          lineHeight: 17,
                          color: floatingFg('secondary'),
                        }}
                      >
                        {r().description}
                      </Text>
                    </If>
                    <View
                      style={{
                        gap: 4,
                        paddingTop: 6,
                        borderTopWidth: theme().geometry.lineWidth,
                        borderTopColor: theme().colors.lineSoft,
                      }}
                    >
                      <View style={{ gap: 1 }}>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.micro,
                            lineHeight: 14,
                            color: floatingFg('muted'),
                          }}
                        >
                          {tr('Model')}
                        </Text>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.caption,
                            lineHeight: 15,
                            color: floatingFg('secondary'),
                          }}
                        >
                          {backendSummary(r())}
                        </Text>
                      </View>
                      <View style={{ gap: 1 }}>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.micro,
                            lineHeight: 14,
                            color: floatingFg('muted'),
                          }}
                        >
                          {tr('Permissions')}
                        </Text>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.caption,
                            lineHeight: 15,
                            color: floatingFg('secondary'),
                          }}
                        >
                          {permissionSummary(r())}
                        </Text>
                      </View>
                      <View style={{ gap: 1 }}>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.micro,
                            lineHeight: 14,
                            color: floatingFg('muted'),
                          }}
                        >
                          {tr('Workspace')}
                        </Text>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.caption,
                            lineHeight: 15,
                            color: floatingFg('secondary'),
                          }}
                        >
                          {r().workspace === 'worktree' ? tr('Worktree') : tr('Same directory')}
                        </Text>
                      </View>
                      <If when={(r().skills?.length ?? 0) > 0}>
                        <View style={{ gap: 1 }}>
                          <Text
                            style={{
                              fontSize: FONT_SIZES.micro,
                              lineHeight: 14,
                              color: floatingFg('muted'),
                            }}
                          >
                            {tr('Skills')}
                          </Text>
                          <Text
                            style={{
                              fontSize: FONT_SIZES.caption,
                              lineHeight: 15,
                              color: floatingFg('secondary'),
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
