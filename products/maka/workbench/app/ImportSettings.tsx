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

import {
  batch,
  cleanup,
  effect,
  platform,
  Scroll,
  signal,
  Text,
  View,
  windowSize,
  type InputRef,
} from 'nsh';
import { Popover } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { AgentImportPreviewItem } from '../../../../packages/plugin-sdk/src/index.js';
import { InlineCallout } from './Feedback';
import { Icon } from './Icon';
import {
  formatImportBytes,
  formatImportToolPreview,
  IMPORT_TOOLS,
  importToolDefaultPathHint,
  importToolSpec,
  type ImportTimeBucket,
} from './importConversationCore';
import type { ImportSettingsOwner } from './importSettingsState';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import { pathBasename } from './pathUtils';
import {
  SettingsBody,
  SettingsButton,
  SettingsRow,
  SettingsSection,
  SettingsSwitchControl,
  settingsColumnStyle,
  settingsInset,
  useSettingsWide,
} from './SettingsPage';
import { formatSidebarRelativeTime, isValidRelativeTimestamp } from './sidebarRelativeTime';
import {
  alphaHex,
  Button,
  controlWellRadius,
  dropdownMotionConfig,
  FONT_SIZES,
  FONT_WEIGHTS,
  layeredColor,
  lookRadius,
  lookShadow,
  PILL,
  resolveSegmentedThumbShadow,
  resolveSurfaceStatusForeground,
  Tooltip,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

const importSingleLineText = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const importBodyTextStyle = () => ({
  fontSize: FONT_SIZES.body,
  lineHeight: platform.idiom === 'terminal' ? 16 : 24,
});
const importCaptionTextStyle = () => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
});
const importCodeTextStyle = () => ({
  fontFamily: 'monospace' as const,
  fontSize: FONT_SIZES.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
});
const importTitleTextStyle = {
  fontSize: FONT_SIZES.title,
  lineHeight: 24,
  letterSpacing: -0.2,
  fontWeight: FONT_WEIGHTS.semibold,
};
const importInputTextStyle = () => {
  const touchIdiom = useUiShared().isTouchIdiom();
  return {
    fontSize: touchIdiom ? 16 : FONT_SIZES.body,
    lineHeight: platform.idiom === 'terminal' ? 16 : touchIdiom ? 22 : 20,
  };
};
const importInk = (alpha: number) => `${useResolvedTheme().colors.text}${alphaHex(alpha)}`;
const importControlShadow = () => {
  const theme = useResolvedTheme();
  const shadow = theme.terminal ? null : lookShadow(theme.look, theme.dark, 0.5);
  return shadow ? { boxShadow: shadow } : {};
};
const importControlStyle = () => {
  const theme = useResolvedTheme();
  const touchIdiom = useUiShared().isTouchIdiom();
  return {
    minHeight: touchIdiom ? 36 : 32,
    paddingHorizontal: 10,
    paddingVertical: theme.terminal ? 8 : 6,
    borderRadius: theme.terminal ? lookRadius(theme.look, 8) : lookRadius(theme.look, PILL),
    justifyContent: 'center' as const,
  };
};
const importInteractiveTransition = () => {
  const theme = useResolvedTheme();
  return theme.terminal || theme.reducedMotion
    ? {}
    : {
        transition: `colors ${theme.motion.hoverOut}ms ${theme.motion.easeOut}, opacity ${theme.motion.hoverOut}ms ${theme.motion.easeOut}`,
      };
};
const importFloatingStyle = () => {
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
const importSheetStyle = (corner = 12, lifted = false) => {
  const theme = useResolvedTheme();
  return {
    backgroundColor: theme.surfaces.sheet.background,
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.lineSoft,
    borderRadius: lookRadius(theme.look, corner),
    ...(lifted && !theme.terminal && theme.surfaces.sheet.boxShadow
      ? { boxShadow: theme.surfaces.sheet.boxShadow }
      : {}),
  };
};
const importSectionHeaderStyle = () => {
  const theme = useResolvedTheme();
  return {
    fontSize: FONT_SIZES.small,
    lineHeight: 20,
    fontWeight: FONT_WEIGHTS.medium,
    color: theme.surfaces.panel.foregrounds.muted,
  };
};
const importMenuLabelStyle = () => ({
  ...importSectionHeaderStyle(),
  color: useResolvedTheme().surfaces.floating.foregrounds.muted,
  paddingHorizontal: 8,
  paddingVertical: 4,
});
const importMenuRowStyle = () => {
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
const importSegmentedThumbStyle = () => {
  const theme = useResolvedTheme();
  const shadow = resolveSegmentedThumbShadow(theme);
  return {
    backgroundColor: theme.surfaces.sheet.background,
    ...(shadow ? { boxShadow: shadow } : {}),
    ...(theme.highContrast
      ? { borderWidth: theme.geometry.lineWidth, borderColor: theme.colors.line }
      : {}),
  };
};
const importCardButtonHover = () => {
  const theme = useResolvedTheme();
  return {
    backgroundColor: theme.terminal
      ? theme.colors.raised
      : layeredColor(
          theme.surfaces.group.background,
          theme.colors.text,
          'hover',
          theme.dark,
          theme.highContrast,
        ),
  };
};
const importCardButtonPress = () => {
  const theme = useResolvedTheme();
  return {
    backgroundColor: theme.terminal
      ? theme.colors.pressed
      : layeredColor(
          theme.surfaces.group.background,
          theme.colors.text,
          'press',
          theme.dark,
          theme.highContrast,
        ),
  };
};
import { WorkspacePicker } from './WorkspacePicker';

function bucketLabel(bucket: ImportTimeBucket): string {
  switch (bucket) {
    case 'today':
      return tr('Today');
    case 'yesterday':
      return tr('Yesterday');
    case 'this_week':
      return tr('This week');
    case 'earlier':
      return tr('Earlier');
  }
}

export function ImportSettings(props: { readonly owner: ImportSettingsOwner }) {
  const owner = props.owner;
  const setWide = useSettingsWide();
  effect(() => setWide(!owner.managingSources()));
  cleanup(() => setWide(false));

  const terminal = platform.idiom === 'terminal';
  const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
  const wideToolbar = () => !terminal && windowSize().width >= 1040;
  const listWidth = () => (windowSize().width >= 1160 ? 336 : 292);
  const searchFocused = signal(false);
  let searchInputRef: InputRef | undefined;

  const renderAddToolButtons = () => (
    <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8, justifyContent: 'center' }}>
      <Each of={IMPORT_TOOLS} key={(tool) => tool.kind}>
        {(tool) => (
          <Button
            emphasis="subtle"
            surface="panel"
            disabled={owner.loadingSources() || owner.busy()}
            accessibilityLabel={tr('Add {tool} folder…', { tool: tool().label })}
            onPress={() => owner.openSourceChooser(tool().kind)}
            style={{
              ...importControlStyle(),
              minHeight: touch ? 36 : 28,
              height: touch ? 36 : 28,
              paddingVertical: 0,
              paddingHorizontal: 12,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              borderWidth: useResolvedTheme().geometry.lineWidth,
              borderColor: useResolvedTheme().colors.lineSoft,
            }}
          >
            <Icon
              name="folder"
              size={14}
              color={useResolvedTheme().surfaces.panel.foregrounds.secondary}
            />
            <Text
              style={{
                fontSize: FONT_SIZES.secondary,
                color: useResolvedTheme().surfaces.panel.foregrounds.text,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {tr('{tool}…', { tool: tool().label })}
            </Text>
          </Button>
        )}
      </Each>
    </View>
  );

  const renderPreviewMessage = (item: () => AgentImportPreviewItem) => {
    const kind = item().kind;
    if (kind === 'user') {
      return (
        <View
          style={{
            ...importSheetStyle(16, true),
            paddingHorizontal: 14,
            paddingVertical: 10,
            gap: 4,
          }}
        >
          <Text
            style={{
              fontSize: FONT_SIZES.small,
              color: useResolvedTheme().surfaces.panel.foregrounds.muted,
              fontWeight: FONT_WEIGHTS.medium,
            }}
          >
            {tr('You')}
          </Text>
          <Text
            style={[
              {
                ...importBodyTextStyle(),
                color: useResolvedTheme().surfaces.panel.foregrounds.text,
              },
              { userSelect: 'text' },
            ]}
          >
            {item().text}
            {item().truncated ? '…' : ''}
          </Text>
        </View>
      );
    }

    if (kind === 'assistant') {
      return (
        <View style={{ paddingHorizontal: 2, gap: 4 }}>
          <Text
            style={{
              fontSize: FONT_SIZES.small,
              color: useResolvedTheme().surfaces.panel.foregrounds.muted,
              fontWeight: FONT_WEIGHTS.medium,
            }}
          >
            {tr('Assistant')}
          </Text>
          <Text
            style={[
              {
                ...importBodyTextStyle(),
                color: useResolvedTheme().surfaces.panel.foregrounds.text,
              },
              { userSelect: 'text' },
            ]}
          >
            {item().text}
            {item().truncated ? '…' : ''}
          </Text>
        </View>
      );
    }

    if (kind === 'tool_call' || kind === 'tool_result') {
      const expanded = () => owner.expandedPreviewIndices().has(item().index);
      const label = kind === 'tool_call' ? tr('Tool call') : tr('Tool result');
      const display = () => formatImportToolPreview(kind, item().text);
      return (
        <View style={{ gap: 4 }}>
          <Button
            emphasis="default"
            surface="panel"
            hoverStyle={importCardButtonHover()}
            activeStyle={importCardButtonPress()}
            accessibilityLabel={label}
            onPress={() => owner.togglePreviewIndex(item().index)}
            style={{
              minHeight: 30,
              height: 30,
              paddingHorizontal: 10,
              paddingVertical: 0,
              borderRadius: lookRadius(useResolvedTheme().look, 8),
              backgroundColor: useResolvedTheme().surfaces.group.background,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <Icon
              name={expanded() ? 'down' : 'right'}
              size={13}
              color={useResolvedTheme().surfaces.panel.foregrounds.muted}
            />
            <Icon
              name="code"
              size={13}
              color={useResolvedTheme().surfaces.panel.foregrounds.secondary}
            />
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {label}
            </Text>
            <Text
              style={{
                ...importSingleLineText,
                flex: 1,
                fontSize: FONT_SIZES.small,
                color: useResolvedTheme().surfaces.panel.foregrounds.muted,
              }}
            >
              {display().snippet}
            </Text>
          </Button>
          <If when={expanded()}>
            <View
              style={{
                backgroundColor: useResolvedTheme().surfaces.group.background,
                borderRadius: lookRadius(useResolvedTheme().look, 8),
                padding: 10,
                borderWidth: useResolvedTheme().geometry.lineWidth,
                borderColor: useResolvedTheme().colors.lineSoft,
              }}
            >
              <Text
                style={[
                  {
                    ...importCodeTextStyle(),
                    fontSize: FONT_SIZES.small,
                    color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
                  },
                  { userSelect: 'text' },
                ]}
              >
                {display().body}
                {item().truncated ? '…' : ''}
              </Text>
            </View>
          </If>
        </View>
      );
    }

    return (
      <View style={{ paddingHorizontal: 2 }}>
        <Text
          style={{
            ...importCaptionTextStyle(),
            color: useResolvedTheme().surfaces.panel.foregrounds.muted,
          }}
        >
          {item().text}
          {item().truncated ? '…' : ''}
        </Text>
      </View>
    );
  };

  const renderToolSegmentedControl = () => (
    <View
      style={{
        flexDirection: 'row',
        flexWrap: 'wrap',
        alignItems: 'center',
        gap: 2,
        padding: 2,
        borderRadius: terminal
          ? lookRadius(useResolvedTheme().look, 8)
          : controlWellRadius(lookRadius(useResolvedTheme().look, PILL), 2),
        backgroundColor: terminal ? useResolvedTheme().surfaces.group.background : importInk(0.055),
        alignSelf: 'flex-start',
      }}
    >
      <Button
        emphasis={owner.toolFilter() === 'all' ? 'bare' : 'subtle'}
        surface="panel"
        selected={owner.toolFilter() === 'all'}
        disabled={owner.actionBusy()}
        accessibilityLabel={tr('All tools')}
        onPress={() => {
          if (!owner.actionBusy()) owner.toolFilter.set('all');
        }}
        style={{
          height: touch ? 32 : 26,
          paddingHorizontal: 11,
          borderRadius: terminal
            ? lookRadius(useResolvedTheme().look, 6)
            : lookRadius(useResolvedTheme().look, PILL),
          flexDirection: 'row',
          alignItems: 'center',
          backgroundColor: 'transparent',
          ...(owner.toolFilter() === 'all' ? importSegmentedThumbStyle() : {}),
        }}
      >
        <Text
          style={{
            fontSize: FONT_SIZES.small,
            fontWeight: owner.toolFilter() === 'all' ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
            color:
              owner.toolFilter() === 'all'
                ? useResolvedTheme().surfaces.panel.foregrounds.text
                : useResolvedTheme().surfaces.panel.foregrounds.secondary,
          }}
        >
          {tr('All')}
        </Text>
      </Button>
      <Each of={owner.configuredTools()} key={(kind) => kind}>
        {(kind) => {
          const spec = () => importToolSpec(kind());
          const active = () => owner.toolFilter() === kind();
          return (
            <Button
              testID={'import-tool-' + kind()}
              emphasis={active() ? 'bare' : 'subtle'}
              surface="panel"
              selected={active()}
              disabled={owner.actionBusy()}
              accessibilityLabel={spec().label}
              onPress={() => {
                if (!owner.actionBusy()) owner.toolFilter.set(kind());
              }}
              style={{
                height: touch ? 32 : 26,
                paddingHorizontal: 11,
                borderRadius: terminal
                  ? lookRadius(useResolvedTheme().look, 6)
                  : lookRadius(useResolvedTheme().look, PILL),
                flexDirection: 'row',
                alignItems: 'center',
                backgroundColor: 'transparent',
                ...(active() ? importSegmentedThumbStyle() : {}),
              }}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.small,
                  fontWeight: active() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                  color: active()
                    ? useResolvedTheme().surfaces.panel.foregrounds.text
                    : useResolvedTheme().surfaces.panel.foregrounds.secondary,
                }}
              >
                {spec().label}
              </Text>
            </Button>
          );
        }}
      </Each>
    </View>
  );

  const renderSearchAndFilters = () => (
    <View
      style={{
        flex: wideToolbar() ? 1 : undefined,
        minWidth: wideToolbar() ? 220 : 0,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
      }}
    >
      <View
        onPress={() => searchInputRef?.focus()}
        focusable={false}
        style={{
          flex: 1,
          minWidth: 140,
          height: touch ? 36 : 30,
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 10,
          gap: 8,
          backgroundColor: searchFocused()
            ? useResolvedTheme().colors.background
            : useResolvedTheme().colors.surface,
          borderWidth: useResolvedTheme().geometry.lineWidth,
          borderColor: searchFocused()
            ? importInk(useResolvedTheme().dark ? 0.32 : 0.24)
            : useResolvedTheme().colors.line,
          borderRadius: platform.idiom === 'terminal' ? 0 : lookRadius(useResolvedTheme().look, 8),
          ...importControlShadow(),
          ...importInteractiveTransition(),
        }}
      >
        <Icon
          name="search"
          size={14}
          color={
            searchFocused()
              ? useResolvedTheme().surfaces.panel.foregrounds.text
              : useResolvedTheme().surfaces.panel.foregrounds.muted
          }
        />
        <Input
          ref={(node) => {
            searchInputRef = node;
          }}
          testID="import-search-input"
          readonly={owner.actionBusy()}
          accessibilityLabel={tr('Search conversations')}
          value={owner.searchDraft()}
          onChange={({ value }) => owner.onSearchDraftChange(value)}
          onFocus={() => searchFocused.set(true)}
          onBlur={() => searchFocused.set(false)}
          placeholder={tr('Search conversations…')}
          style={{
            flex: 1,
            minWidth: 0,
            height: '100%',
            color: useResolvedTheme().surfaces.panel.foregrounds.text,
            placeholderColor: useResolvedTheme().surfaces.panel.foregrounds.muted,
            backgroundColor: 'transparent',
            borderWidth: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            ...importInputTextStyle(),
            ...(touch || terminal ? {} : { fontSize: FONT_SIZES.secondary, lineHeight: 18 }),
          }}
        />
        <If when={Boolean(owner.searchDraft())}>
          <Button
            emphasis="subtle"
            surface="panel"
            size="sm"
            disabled={owner.actionBusy()}
            accessibilityLabel={tr('Clear search')}
            onPress={owner.clearSearch}
            style={{
              width: 22,
              minHeight: 22,
              height: 22,
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: lookRadius(useResolvedTheme().look, 6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon
              name="close"
              size={12}
              color={useResolvedTheme().surfaces.panel.foregrounds.muted}
            />
          </Button>
        </If>
      </View>

      <Popover
        open={owner.filterPopoverOpen()}
        onOpenChange={({ open }) => {
          if (open && owner.actionBusy()) return;
          if (!open) owner.commitCwdDraft();
          owner.filterPopoverOpen.set(open);
        }}
        align="end"
        offset={4}
        margin={8}
        {...dropdownMotionConfig(useResolvedTheme(), 'bottom', 'end')}
        style={{ flexShrink: 0 }}
        popupStyle={{ ...importFloatingStyle(), width: 280, padding: 12, gap: 10 }}
        trigger={
          <Button
            testID="import-filters-button"
            emphasis="subtle"
            surface="panel"
            disabled={owner.actionBusy()}
            selected={owner.filterPopoverOpen() || owner.hasActiveFilters()}
            accessibilityLabel={tr('Filters')}
            style={{
              ...importControlStyle(),
              minHeight: touch ? 36 : 30,
              height: touch ? 36 : 30,
              paddingVertical: 0,
              paddingHorizontal: 10,
              borderWidth: useResolvedTheme().geometry.lineWidth,
              borderColor: owner.hasActiveFilters()
                ? useResolvedTheme().colors.line
                : useResolvedTheme().colors.lineSoft,
              backgroundColor: owner.hasActiveFilters()
                ? useResolvedTheme().states.selected
                : 'transparent',
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <Icon
              name="filter"
              size={14}
              color={
                owner.hasActiveFilters()
                  ? useResolvedTheme().surfaces.panel.foregrounds.text
                  : useResolvedTheme().surfaces.panel.foregrounds.secondary
              }
            />
            <Text
              style={{
                fontSize: FONT_SIZES.secondary,
                color: owner.hasActiveFilters()
                  ? useResolvedTheme().surfaces.panel.foregrounds.text
                  : useResolvedTheme().surfaces.panel.foregrounds.secondary,
                fontWeight: owner.hasActiveFilters() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
              }}
            >
              {tr('Filters')}
            </Text>
            <If when={owner.hasActiveFilters()}>
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: useResolvedTheme().colors.accent,
                }}
              />
            </If>
          </Button>
        }
      >
        <View style={{ gap: 6 }}>
          <Text style={importMenuLabelStyle()}>{tr('Project folder')}</Text>
          <Scroll style={{ maxHeight: 200 }}>
            <View style={{ gap: 2 }}>
              <Button
                emphasis="quiet"
                surface="panel"
                fullWidth
                selected={owner.cwdFilter() === null}
                accessibilityLabel={tr('All folders')}
                onPress={owner.clearCwdFilter}
                style={{
                  ...importMenuRowStyle(),
                  width: '100%',
                  justifyContent: 'space-between',
                  backgroundColor: 'transparent',
                }}
                hoverStyle={{ backgroundColor: useResolvedTheme().surfaces.floating.states.hover }}
                activeStyle={{ backgroundColor: useResolvedTheme().surfaces.floating.states.press }}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.secondary,
                    color: useResolvedTheme().surfaces.floating.foregrounds.text,
                  }}
                >
                  {tr('All folders')}
                </Text>
                <If when={owner.cwdFilter() === null}>
                  <Icon
                    name="check"
                    size={14}
                    color={useResolvedTheme().surfaces.floating.foregrounds.accentText}
                  />
                </If>
              </Button>
              <Each of={owner.projects()} key={(project) => project.id}>
                {(project) => {
                  const active = () => owner.cwdFilter() === project().path;
                  return (
                    <Button
                      emphasis="quiet"
                      surface="panel"
                      fullWidth
                      selected={active()}
                      accessibilityLabel={project().name}
                      onPress={() => owner.selectProjectCwd(project().path)}
                      style={{
                        ...importMenuRowStyle(),
                        width: '100%',
                        justifyContent: 'space-between',
                        backgroundColor: 'transparent',
                      }}
                      hoverStyle={{
                        backgroundColor: useResolvedTheme().surfaces.floating.states.hover,
                      }}
                      activeStyle={{
                        backgroundColor: useResolvedTheme().surfaces.floating.states.press,
                      }}
                    >
                      <Text
                        style={{
                          ...importSingleLineText,
                          flex: 1,
                          fontSize: FONT_SIZES.secondary,
                          color: useResolvedTheme().surfaces.floating.foregrounds.text,
                        }}
                      >
                        {project().name}
                      </Text>
                      <If when={active()}>
                        <Icon
                          name="check"
                          size={14}
                          color={useResolvedTheme().surfaces.floating.foregrounds.accentText}
                        />
                      </If>
                    </Button>
                  );
                }}
              </Each>
            </View>
          </Scroll>
          <Input
            accessibilityLabel={tr('Filter by folder path')}
            value={owner.cwdDraft()}
            onChange={({ value }) => owner.cwdDraft.set(value)}
            onSubmit={owner.commitCwdDraft}
            onBlur={owner.commitCwdDraft}
            placeholder={tr('Folder path…')}
            style={{
              height: 30,
              paddingHorizontal: 8,
              color: useResolvedTheme().surfaces.panel.foregrounds.text,
              placeholderColor: useResolvedTheme().surfaces.panel.foregrounds.muted,
              backgroundColor: useResolvedTheme().colors.background,
              borderWidth: useResolvedTheme().geometry.lineWidth,
              borderColor: useResolvedTheme().colors.lineSoft,
              borderRadius:
                platform.idiom === 'terminal' ? 0 : lookRadius(useResolvedTheme().look, 8),
              ...importInputTextStyle(),
              fontSize: FONT_SIZES.small,
            }}
            focusStyle={{ borderColor: useResolvedTheme().colors.line }}
          />
        </View>
        <View
          style={{
            height: useResolvedTheme().geometry.lineWidth,
            backgroundColor: useResolvedTheme().colors.lineSoft,
          }}
        />
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
          }}
        >
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              color: useResolvedTheme().surfaces.panel.foregrounds.text,
            }}
          >
            {tr('Include archived')}
          </Text>
          <SettingsSwitchControl
            accessibilityLabel={tr('Include archived')}
            checked={owner.includeArchived()}
            disabled={owner.actionBusy()}
            onChange={() => owner.includeArchived.set(!owner.includeArchived())}
          />
        </View>
      </Popover>
    </View>
  );

  const renderActiveFilterChips = () => (
    <If when={owner.hasActiveFilters()}>
      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: 6,
        }}
      >
        <If when={Boolean(owner.cwdFilter())}>
          <Button
            emphasis="default"
            surface="panel"
            size="sm"
            hoverStyle={importCardButtonHover()}
            activeStyle={importCardButtonPress()}
            disabled={owner.actionBusy()}
            accessibilityLabel={tr('Clear folder filter')}
            tooltip={<Tooltip content={owner.cwdFilter() ?? ''} />}
            onPress={owner.clearCwdFilter}
            style={{
              minHeight: 24,
              height: 24,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: lookRadius(useResolvedTheme().look, PILL),
              backgroundColor: useResolvedTheme().surfaces.group.background,
              borderWidth: useResolvedTheme().geometry.lineWidth,
              borderColor: useResolvedTheme().colors.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
            }}
          >
            <Icon
              name="folder"
              size={12}
              color={useResolvedTheme().surfaces.panel.foregrounds.secondary}
            />
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
              }}
            >
              {pathBasename(owner.cwdFilter()!)}
            </Text>
            <Icon
              name="close"
              size={11}
              color={useResolvedTheme().surfaces.panel.foregrounds.muted}
            />
          </Button>
        </If>
        <If when={owner.includeArchived()}>
          <Button
            emphasis="default"
            surface="panel"
            size="sm"
            hoverStyle={importCardButtonHover()}
            activeStyle={importCardButtonPress()}
            disabled={owner.actionBusy()}
            accessibilityLabel={tr('Disable include archived')}
            onPress={() => owner.includeArchived.set(false)}
            style={{
              minHeight: 24,
              height: 24,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: lookRadius(useResolvedTheme().look, PILL),
              backgroundColor: useResolvedTheme().surfaces.group.background,
              borderWidth: useResolvedTheme().geometry.lineWidth,
              borderColor: useResolvedTheme().colors.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
            }}
          >
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
              }}
            >
              {tr('Include archived')}
            </Text>
            <Icon
              name="close"
              size={11}
              color={useResolvedTheme().surfaces.panel.foregrounds.muted}
            />
          </Button>
        </If>
        <Button
          emphasis="subtle"
          surface="panel"
          size="sm"
          disabled={owner.actionBusy()}
          accessibilityLabel={tr('Clear filters')}
          onPress={owner.clearAllFilters}
          style={{
            minHeight: 24,
            height: 24,
            paddingHorizontal: 8,
            paddingVertical: 0,
            borderRadius: lookRadius(useResolvedTheme().look, 6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Text
            style={{
              fontSize: FONT_SIZES.small,
              color: useResolvedTheme().surfaces.panel.foregrounds.muted,
            }}
          >
            {tr('Clear')}
          </Text>
        </Button>
      </View>
    </If>
  );

  const renderListPane = () => (
    <View
      style={{
        width: owner.narrowLayout() ? '100%' : listWidth(),
        flex: owner.narrowLayout() ? 1 : undefined,
        flexShrink: 0,
        minHeight: 0,
        paddingRight: owner.narrowLayout() ? 0 : 8,
        borderRightWidth: owner.narrowLayout() ? 0 : useResolvedTheme().geometry.lineWidth,
        borderRightColor: useResolvedTheme().colors.lineSoft,
      }}
    >
      <If
        when={!owner.loadingCatalog() || owner.items().length > 0}
        else={
          <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 }}>
            <LoadingIndicator label={tr('Loading conversations…')} />
          </View>
        }
      >
        <If
          when={owner.items().length > 0}
          else={
            <View
              style={{
                flex: 1,
                alignItems: 'center',
                justifyContent: 'center',
                padding: 24,
                gap: 10,
              }}
            >
              <Text
                style={{
                  ...importCaptionTextStyle(),
                  color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                  textAlign: 'center',
                }}
              >
                {owner.catalogError() || tr('No matching conversations.')}
              </Text>
              <If when={Boolean(owner.searchText()) || owner.hasActiveFilters()}>
                <SettingsButton
                  label={tr('Clear filters')}
                  tone="quiet"
                  onPress={owner.clearAllFilters}
                />
              </If>
            </View>
          }
        >
          <Scroll
            style={{ flex: 1, minHeight: 0 }}
            onScroll={(event) => {
              const remaining = event.contentSize.height - event.size.height - event.offset.y;
              if (
                remaining <= 120 &&
                owner.hasMoreCatalog() &&
                !owner.loadingMore() &&
                !owner.loadingCatalog() &&
                !owner.loadMoreError()
              ) {
                void owner.fetchCatalogPage(false);
              }
            }}
          >
            <View style={{ paddingVertical: 8 }}>
              <If when={Boolean(owner.catalogError())}>
                <View style={{ paddingLeft: settingsInset, paddingRight: 8, paddingBottom: 8 }}>
                  <InlineCallout
                    tone="warning"
                    message={owner.catalogError()}
                    onDismiss={() => owner.catalogError.set('')}
                  />
                </View>
              </If>
              <Each of={owner.groupedItems()} key={(group) => group.bucket}>
                {(group) => (
                  <View style={{ paddingBottom: 6 }}>
                    <Text
                      style={{
                        ...importSectionHeaderStyle(),
                        paddingLeft: settingsInset,
                        paddingRight: 8,
                        paddingTop: 8,
                        paddingBottom: 4,
                      }}
                    >
                      {bucketLabel(group().bucket)}
                    </Text>
                    <Each of={group().items} key={(item) => item.key}>
                      {(item) => {
                        const active = () => owner.selectedKey() === item().key;
                        const spec = () => importToolSpec(item().tool);
                        const folder = () =>
                          item().entry.cwd ? pathBasename(item().entry.cwd!) : '';
                        const subtitle = () => {
                          const parts: string[] = [];
                          if (owner.toolFilter() === 'all') {
                            parts.push(spec().label);
                          }
                          const dir = folder();
                          if (dir) parts.push(dir);
                          else if (parts.length === 0) parts.push(spec().label);
                          if (item().entry.archived) parts.push(tr('Archived'));
                          return parts.join(' · ');
                        };
                        return (
                          <Button
                            testID={'import-entry-' + item().entry.id}
                            emphasis="subtle"
                            surface="panel"
                            selected={active()}
                            disabled={owner.actionBusy()}
                            accessibilityLabel={item().entry.title || tr('Untitled conversation')}
                            onPress={() => owner.selectEntry(item())}
                            style={{
                              marginLeft: Math.max(0, settingsInset - 8),
                              marginRight: owner.narrowLayout()
                                ? Math.max(0, settingsInset - 8)
                                : 0,
                              marginVertical: 1,
                              paddingHorizontal: 8,
                              paddingVertical: 8,
                              borderRadius: lookRadius(useResolvedTheme().look, 8),
                              flexDirection: 'column',
                              alignItems: 'stretch',
                              gap: 3,
                              ...(active()
                                ? { backgroundColor: useResolvedTheme().states.selected }
                                : {}),
                            }}
                          >
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 6,
                                minWidth: 0,
                              }}
                            >
                              <Text
                                style={{
                                  ...importSingleLineText,
                                  flex: 1,
                                  fontSize: FONT_SIZES.secondary,
                                  fontWeight: active() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                                  color: useResolvedTheme().surfaces.panel.foregrounds.text,
                                }}
                              >
                                {item().entry.title || tr('Untitled conversation')}
                              </Text>
                              <If when={Boolean(item().entry.importedSessionId)}>
                                <View
                                  style={{
                                    backgroundColor: useResolvedTheme().surfaces.inline.background,
                                    borderRadius: lookRadius(useResolvedTheme().look, 4),
                                    paddingHorizontal: 6,
                                    paddingVertical: 1,
                                    flexShrink: 0,
                                  }}
                                >
                                  <Text
                                    style={{
                                      fontSize: FONT_SIZES.micro,
                                      color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                                      fontWeight: FONT_WEIGHTS.medium,
                                    }}
                                  >
                                    {tr('Imported')}
                                  </Text>
                                </View>
                              </If>
                            </View>
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 8,
                                minWidth: 0,
                              }}
                            >
                              <Text
                                style={{
                                  ...importSingleLineText,
                                  flex: 1,
                                  fontSize: FONT_SIZES.small,
                                  color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                                }}
                              >
                                {subtitle()}
                              </Text>
                              <If when={isValidRelativeTimestamp(item().entry.updatedAt)}>
                                <Text
                                  style={{
                                    fontSize: FONT_SIZES.small,
                                    color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                                    fontVariant: ['tabular-nums'],
                                    flexShrink: 0,
                                  }}
                                >
                                  {formatSidebarRelativeTime(
                                    item().entry.updatedAt!,
                                    owner.now(),
                                    tr('now'),
                                  )}
                                </Text>
                              </If>
                            </View>
                          </Button>
                        );
                      }}
                    </Each>
                  </View>
                )}
              </Each>
              <If when={owner.loadingMore()}>
                <View style={{ paddingVertical: 10, alignItems: 'center' }}>
                  <LoadingIndicator label={tr('Loading more…')} />
                </View>
              </If>
              <If when={Boolean(owner.loadMoreError())}>
                <View
                  style={{
                    paddingHorizontal: 10,
                    paddingVertical: 8,
                    gap: 6,
                    alignItems: 'center',
                  }}
                >
                  <Text
                    style={{
                      ...importCaptionTextStyle(),
                      color: resolveSurfaceStatusForeground(useResolvedTheme(), 'panel', 'danger'),
                      textAlign: 'center',
                    }}
                  >
                    {owner.loadMoreError()}
                  </Text>
                  <SettingsButton
                    label={tr('Retry')}
                    tone="quiet"
                    onPress={() => void owner.fetchCatalogPage(false)}
                  />
                </View>
              </If>
            </View>
          </Scroll>
        </If>
      </If>
    </View>
  );

  const renderPreviewPane = () => {
    const item = () => owner.selectedItem();
    const currentPreview = () => owner.preview();
    const previewLeft = () => (owner.narrowLayout() ? settingsInset : 20);
    const previewRight = () => (owner.narrowLayout() ? settingsInset : 0);
    return (
      <View
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
        }}
      >
        <If
          when={item()}
          else={
            <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 }}>
              <Text
                style={{
                  ...importCaptionTextStyle(),
                  color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                }}
              >
                {tr('Select a conversation to preview.')}
              </Text>
            </View>
          }
        >
          <If
            when={!owner.loadingPreview() || currentPreview()}
            else={
              <View
                style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 }}
              >
                <LoadingIndicator label={tr('Loading preview…')} />
              </View>
            }
          >
            <If
              when={currentPreview()}
              else={
                <View
                  style={{
                    flex: 1,
                    alignItems: 'center',
                    justifyContent: 'center',
                    padding: 24,
                    gap: 6,
                  }}
                >
                  <Text
                    style={{
                      ...importCaptionTextStyle(),
                      color: resolveSurfaceStatusForeground(useResolvedTheme(), 'panel', 'danger'),
                      textAlign: 'center',
                    }}
                  >
                    {owner.previewError() || tr('Could not load conversation preview.')}
                  </Text>
                  <If when={Boolean(owner.previewErrorDetail())}>
                    <Text
                      style={{
                        ...importCaptionTextStyle(),
                        color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                        textAlign: 'center',
                      }}
                    >
                      {owner.previewErrorDetail()}
                    </Text>
                  </If>
                </View>
              }
            >
              <View
                style={{
                  paddingLeft: previewLeft(),
                  paddingRight: previewRight(),
                  paddingTop: 12,
                  paddingBottom: 12,
                  borderBottomWidth: useResolvedTheme().geometry.lineWidth,
                  borderBottomColor: useResolvedTheme().colors.lineSoft,
                  gap: 6,
                }}
              >
                <Input
                  testID="import-title-input"
                  accessibilityLabel={tr('Conversation title')}
                  value={owner.titleDraft()}
                  readonly={owner.actionBusy()}
                  onChange={({ value }) => {
                    owner.titleDraft.set(value);
                    owner.titleEditedByUser.set(true);
                  }}
                  placeholder={tr('Untitled conversation')}
                  style={{
                    height: terminal ? 16 : 34,
                    marginHorizontal: terminal ? 0 : -8,
                    paddingHorizontal: 8,
                    color: useResolvedTheme().surfaces.panel.foregrounds.text,
                    placeholderColor: useResolvedTheme().surfaces.panel.foregrounds.muted,
                    backgroundColor: 'transparent',
                    borderWidth: useResolvedTheme().geometry.lineWidth,
                    borderColor: 'transparent',
                    borderRadius: lookRadius(useResolvedTheme().look, 8),
                    ...importTitleTextStyle,
                  }}
                  focusStyle={{
                    borderColor: useResolvedTheme().colors.line,
                    backgroundColor: useResolvedTheme().colors.background,
                  }}
                />
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                    minWidth: 0,
                  }}
                >
                  <Text
                    style={{
                      fontSize: FONT_SIZES.small,
                      color: useResolvedTheme().surfaces.panel.foregrounds.secondary,
                      fontVariant: ['tabular-nums'],
                      flexShrink: 0,
                    }}
                  >
                    {tr('{tool} · {count} items · {size}', {
                      tool: importToolSpec(item()!.tool).label,
                      count: currentPreview()!.records,
                      size: formatImportBytes(currentPreview()!.bytes),
                    })}
                  </Text>
                  <If when={Boolean(currentPreview()!.cwd)}>
                    <Text
                      tooltip={<Tooltip content={currentPreview()!.cwd ?? ''} />}
                      style={{
                        ...importSingleLineText,
                        flex: 1,
                        fontSize: FONT_SIZES.small,
                        color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                      }}
                    >
                      {currentPreview()!.cwd!}
                    </Text>
                  </If>
                </View>
                <If when={currentPreview()!.incompleteTail}>
                  <InlineCallout
                    tone="warning"
                    message={tr(
                      'The end of this source conversation is incomplete and was skipped.',
                    )}
                  />
                </If>
                <If when={currentPreview()!.attachmentsUnavailable}>
                  <InlineCallout
                    tone="warning"
                    message={tr(
                      'An attachment is missing or damaged. Restore it in the source folder and reopen this preview to import.',
                    )}
                  />
                </If>
                <If when={owner.changedNotice() && !currentPreview()!.attachmentsUnavailable}>
                  <InlineCallout
                    tone="warning"
                    message={tr(
                      'This conversation changed while previewing. The latest version is loaded—confirm again to import.',
                    )}
                  />
                </If>
                <If when={Boolean(owner.previewError())}>
                  <InlineCallout
                    tone="danger"
                    message={
                      owner.previewErrorDetail()
                        ? owner.previewError() + ' (' + owner.previewErrorDetail() + ')'
                        : owner.previewError()
                    }
                    onDismiss={() => {
                      owner.previewError.set('');
                      owner.previewErrorDetail.set('');
                    }}
                  />
                </If>
                <If when={Boolean(owner.actionError())}>
                  <InlineCallout
                    tone="danger"
                    message={owner.actionError()}
                    onDismiss={() => owner.actionError.set('')}
                  />
                </If>
              </View>
              <Scroll style={{ flex: 1, minHeight: 0 }}>
                <View
                  style={{
                    width: '100%',
                    maxWidth: 740,
                    alignSelf: 'center',
                    paddingLeft: previewLeft(),
                    paddingRight: owner.narrowLayout() ? settingsInset : 4,
                    paddingVertical: 16,
                    gap: 16,
                  }}
                >
                  <Each
                    of={owner.previewItems()}
                    key={(msg) => `${currentPreview()?.selection.digest ?? ''}:${msg.index}`}
                  >
                    {(msg) => renderPreviewMessage(msg)}
                  </Each>
                  <If when={Boolean(owner.previewMoreError())}>
                    <InlineCallout
                      tone="danger"
                      message={owner.previewMoreError()}
                      onDismiss={() => owner.previewMoreError.set('')}
                    />
                  </If>
                  <If when={currentPreview()!.next !== null}>
                    <View style={{ alignItems: 'center', paddingTop: 4 }}>
                      <SettingsButton
                        label={
                          owner.loadingMorePreview()
                            ? tr('Loading more…')
                            : tr('Load more messages')
                        }
                        tone="quiet"
                        disabled={owner.loadingMorePreview()}
                        onPress={() => void owner.loadMorePreview()}
                      />
                    </View>
                  </If>
                </View>
              </Scroll>
              <View
                style={{
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 12,
                  paddingLeft: previewLeft(),
                  paddingRight: previewRight(),
                  paddingTop: 12,
                  paddingBottom: terminal ? 0 : 14,
                  borderTopWidth: useResolvedTheme().geometry.lineWidth,
                  borderTopColor: useResolvedTheme().colors.lineSoft,
                }}
              >
                <Button
                  testID="import-workspace-button"
                  emphasis="subtle"
                  surface="panel"
                  disabled={owner.actionBusy()}
                  accessibilityLabel={tr('Target workspace')}
                  tooltip={
                    <Tooltip content={owner.targetWorkspacePath() ?? tr('Choose workspace…')} />
                  }
                  onPress={owner.openWorkspaceChooser}
                  style={{
                    ...importControlStyle(),
                    minHeight: touch ? 36 : 28,
                    height: touch ? 36 : 28,
                    paddingVertical: 0,
                    paddingHorizontal: 10,
                    borderWidth: useResolvedTheme().geometry.lineWidth,
                    borderColor: useResolvedTheme().colors.lineSoft,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    flexShrink: 1,
                    minWidth: 0,
                    maxWidth: 340,
                  }}
                >
                  <Icon
                    name="folder"
                    size={14}
                    color={useResolvedTheme().surfaces.panel.foregrounds.secondary}
                  />
                  <Text
                    style={{
                      fontSize: FONT_SIZES.small,
                      color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                    }}
                  >
                    {tr('Workspace')}
                  </Text>
                  <Text
                    style={{
                      ...importSingleLineText,
                      flexShrink: 1,
                      fontSize: FONT_SIZES.secondary,
                      color: owner.targetWorkspacePath()
                        ? useResolvedTheme().surfaces.panel.foregrounds.text
                        : useResolvedTheme().surfaces.panel.foregrounds.muted,
                      fontWeight: FONT_WEIGHTS.medium,
                    }}
                  >
                    {owner.targetWorkspacePath()
                      ? pathBasename(owner.targetWorkspacePath()!)
                      : tr('Choose workspace…')}
                  </Text>
                  <Icon
                    name="down"
                    size={12}
                    color={useResolvedTheme().surfaces.panel.foregrounds.muted}
                  />
                </Button>

                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  <If
                    when={Boolean(item()?.entry.importedSessionId)}
                    else={
                      <SettingsButton
                        label={owner.importing() ? tr('Importing…') : tr('Import & Open')}
                        tone="primary"
                        disabled={!owner.canImportCopy()}
                        onPress={() => void owner.runImportCopy()}
                      />
                    }
                  >
                    <SettingsButton
                      label={owner.importing() ? tr('Importing…') : tr('Import new copy')}
                      tone="quiet"
                      disabled={!owner.canImportCopy()}
                      onPress={() => void owner.runImportCopy()}
                    />
                    <SettingsButton
                      label={tr('Open imported')}
                      tone="primary"
                      disabled={owner.actionBusy()}
                      onPress={() => void owner.openExistingImported()}
                    />
                  </If>
                </View>
              </View>
            </If>
          </If>
        </If>
      </View>
    );
  };

  const renderSourcesManager = () => (
    <SettingsBody>
      <If when={Boolean(owner.sourceMutationError())}>
        <InlineCallout
          tone="danger"
          message={owner.sourceMutationError()}
          onDismiss={() => owner.sourceMutationError.set('')}
        />
      </If>
      <If
        when={!owner.loadingSources()}
        else={
          <View style={{ alignItems: 'center', justifyContent: 'center', padding: 32 }}>
            <LoadingIndicator label={tr('Checking for local conversations…')} />
          </View>
        }
      >
        <If
          when={!owner.sourcesError()}
          else={
            <View
              style={{
                alignItems: 'center',
                justifyContent: 'center',
                padding: 32,
                gap: 12,
              }}
            >
              <Text
                style={{
                  ...importCaptionTextStyle(),
                  color: resolveSurfaceStatusForeground(useResolvedTheme(), 'panel', 'danger'),
                  textAlign: 'center',
                }}
              >
                {owner.sourcesError()}
              </Text>
              <SettingsButton
                label={tr('Retry')}
                tone="quiet"
                onPress={() => void owner.loadSourcesAndCatalog(true)}
              />
            </View>
          }
        >
          <SettingsSection title={tr('Configured sources')}>
            <If
              when={owner.sources().length > 0}
              else={
                <View style={{ paddingHorizontal: 16, paddingVertical: 14 }}>
                  <Text
                    style={{
                      ...importCaptionTextStyle(),
                      color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                    }}
                  >
                    {tr('No folders added yet.')}
                  </Text>
                </View>
              }
            >
              <Each of={owner.sources()} key={(source) => source.id}>
                {(source, idx) => (
                  <SettingsRow
                    label={source().name}
                    description={source().path}
                    line={idx() > 0}
                    trailing={
                      <Button
                        emphasis="subtle"
                        surface="panel"
                        disabled={owner.loadingSources() || owner.busy()}
                        accessibilityLabel={tr('Remove source {name}', { name: source().name })}
                        onPress={() => void owner.removeSource(source().id)}
                        style={{
                          width: 28,
                          height: 28,
                          borderRadius: lookRadius(useResolvedTheme().look, 8),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon
                          name="trash"
                          size={14}
                          color={useResolvedTheme().surfaces.panel.foregrounds.muted}
                        />
                      </Button>
                    }
                  />
                )}
              </Each>
            </If>
          </SettingsSection>

          <SettingsSection title={tr('Add folder')}>
            <Each of={IMPORT_TOOLS} key={(tool) => tool.kind}>
              {(tool, idx) => (
                <If
                  when={tool().kind === 'open_code'}
                  else={
                    <SettingsRow
                      label={tool().label}
                      description={tr('Default folder: {path}', {
                        path: importToolDefaultPathHint(tool()),
                      })}
                      line={idx() > 0}
                      trailing={
                        <SettingsButton
                          label={tr('Add folder…')}
                          disabled={owner.loadingSources() || owner.busy()}
                          onPress={() => owner.openSourceChooser(tool().kind)}
                        />
                      }
                    />
                  }
                >
                  <SettingsRow
                    label={tool().label}
                    description={tr('Default folder: {path}', {
                      path: importToolDefaultPathHint(tool()),
                    })}
                    line={idx() > 0}
                    below={
                      <View
                        style={{
                          flexDirection: 'row',
                          flexWrap: 'wrap',
                          alignItems: 'center',
                          gap: 8,
                          paddingTop: 4,
                        }}
                      >
                        <Text
                          style={{
                            fontSize: FONT_SIZES.small,
                            color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                          }}
                        >
                          {tr('OpenCode database')}
                        </Text>
                        <Input
                          accessibilityLabel={tr('OpenCode database filename')}
                          value={owner.openCodeDbName()}
                          onChange={({ value }) => owner.openCodeDbName.set(value)}
                          placeholder="opencode.db"
                          style={{
                            width: 180,
                            height: 28,
                            paddingHorizontal: 8,
                            color: useResolvedTheme().surfaces.panel.foregrounds.text,
                            placeholderColor: useResolvedTheme().surfaces.panel.foregrounds.muted,
                            backgroundColor: useResolvedTheme().colors.background,
                            borderWidth: useResolvedTheme().geometry.lineWidth,
                            borderColor: useResolvedTheme().colors.lineSoft,
                            borderRadius:
                              platform.idiom === 'terminal'
                                ? 0
                                : lookRadius(useResolvedTheme().look, 8),
                            ...importInputTextStyle(),
                            fontSize: FONT_SIZES.small,
                          }}
                          focusStyle={{ borderColor: useResolvedTheme().colors.line }}
                        />
                      </View>
                    }
                    trailing={
                      <SettingsButton
                        label={tr('Add folder…')}
                        disabled={owner.loadingSources() || owner.busy()}
                        onPress={() => owner.openSourceChooser(tool().kind)}
                      />
                    }
                  />
                </If>
              )}
            </Each>
          </SettingsSection>
        </If>
      </If>
    </SettingsBody>
  );

  const activePicker = () => owner.pickerOverlay();

  return (
    <>
      <If when={!owner.managingSources()} else={renderSourcesManager()}>
        <View
          style={{
            ...settingsColumnStyle(true),
            flex: 1,
            minHeight: 0,
          }}
        >
          <If
            when={!owner.loadingSources()}
            else={
              <View
                style={{ flex: 1, alignItems: 'center', justifyContent: 'center', padding: 32 }}
              >
                <LoadingIndicator label={tr('Checking for local conversations…')} />
              </View>
            }
          >
            <If
              when={!owner.sourcesError()}
              else={
                <View
                  style={{
                    flex: 1,
                    alignItems: 'center',
                    justifyContent: 'center',
                    padding: 32,
                    gap: 12,
                  }}
                >
                  <Text
                    style={{
                      ...importCaptionTextStyle(),
                      color: resolveSurfaceStatusForeground(useResolvedTheme(), 'panel', 'danger'),
                      textAlign: 'center',
                    }}
                  >
                    {owner.sourcesError()}
                  </Text>
                  <SettingsButton
                    label={tr('Retry')}
                    tone="quiet"
                    onPress={() => void owner.loadSourcesAndCatalog(true)}
                  />
                </View>
              }
            >
              <If
                when={owner.sources().length > 0}
                else={
                  <View
                    style={{
                      flex: 1,
                      alignItems: 'center',
                      justifyContent: 'center',
                      padding: 32,
                      gap: 12,
                    }}
                  >
                    <Icon
                      name="folderOpen"
                      size={24}
                      color={useResolvedTheme().surfaces.panel.foregrounds.muted}
                    />
                    <Text
                      style={{
                        fontSize: FONT_SIZES.body,
                        fontWeight: FONT_WEIGHTS.medium,
                        color: useResolvedTheme().surfaces.panel.foregrounds.text,
                      }}
                    >
                      {tr('No conversation sources found')}
                    </Text>
                    <Text
                      style={{
                        ...importCaptionTextStyle(),
                        color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                        textAlign: 'center',
                        maxWidth: 440,
                      }}
                    >
                      {tr(
                        'Choose a Claude Code, Codex, DeepSeek Harness, OpenCode, or Antigravity folder to browse and import conversations.',
                      )}
                    </Text>
                    {renderAddToolButtons()}
                    <If when={Boolean(owner.sourceMutationError())}>
                      <InlineCallout
                        tone="danger"
                        message={owner.sourceMutationError()}
                        onDismiss={() => owner.sourceMutationError.set('')}
                      />
                    </If>
                  </View>
                }
              >
                <View
                  style={{
                    paddingLeft: 0,
                    paddingRight: 0,
                    paddingTop: 2,
                    paddingBottom: 12,
                    borderBottomWidth: useResolvedTheme().geometry.lineWidth,
                    borderBottomColor: useResolvedTheme().colors.lineSoft,
                    gap: 8,
                  }}
                >
                  <View
                    style={{
                      flexDirection: wideToolbar() ? 'row' : 'column',
                      alignItems: wideToolbar() ? 'center' : 'stretch',
                      gap: 8,
                    }}
                  >
                    {renderToolSegmentedControl()}
                    {renderSearchAndFilters()}
                  </View>
                  {renderActiveFilterChips()}
                </View>

                <If
                  when={!owner.narrowLayout()}
                  else={
                    <View style={{ flex: 1, minHeight: 0, flexDirection: 'column' }}>
                      <If when={owner.narrowStep() === 'list'} else={renderPreviewPane()}>
                        {renderListPane()}
                      </If>
                    </View>
                  }
                >
                  <View style={{ flex: 1, minHeight: 0, flexDirection: 'row' }}>
                    {renderListPane()}
                    {renderPreviewPane()}
                  </View>
                </If>
              </If>
            </If>
          </If>
        </View>
      </If>

      <If when={activePicker()}>
        {(choice) => {
          const current = choice();
          return (
            <WorkspacePicker
              instance={current.instance}
              purpose={current.kind === 'source' ? 'project' : 'workspace'}
              target={
                current.kind === 'source'
                  ? {
                      name: '',
                      hostFs: owner.host.localFolderPicker !== false,
                      wslDistro: owner.host.wslDistro,
                      query: owner.queryDirectories,
                    }
                  : undefined
              }
              current={() => owner.pickerOverlay()?.instance === current.instance}
              close={(instance) => {
                if (owner.pickerOverlay()?.instance !== instance) return false;
                owner.pickerOverlay.set(null);
                return true;
              }}
              create={(workspace) => {
                if (workspace.kind !== 'directory') return;
                if (current.kind === 'workspace') {
                  owner.setManualWorkspacePath(workspace.path);
                  return;
                }
                void owner.addSourceFolder(current.tool, workspace.path);
              }}
            />
          );
        }}
      </If>
    </>
  );
}
