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
  ActionButton,
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  controlShadow,
  controlStyle,
  dropdownMotionProps,
  floatingStyle,
  fontSizes,
  fontWeights,
  ink,
  controlWellRadius,
  inputBorderRadius,
  inputTextStyle,
  interactiveTransition,
  isDark,
  lineWidth,
  menuLabelStyle,
  menuRowStyle,
  PILL,
  radius,
  sectionHeaderTextStyle,
  segmentedThumbStyle,
  selectedRowStyle,
  sheetStyle,
  singleLineText,
  stateLayer,
  textTooltip,
  titleTextStyle,
} from './ui';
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
            surface="subtle"
            disabled={owner.loadingSources() || owner.busy()}
            accessibilityLabel={tr('Add {tool} folder…', { tool: tool().label })}
            onPress={() => owner.openSourceChooser(tool().kind)}
            style={{
              ...controlStyle(),
              minHeight: touch ? 36 : 28,
              height: touch ? 36 : 28,
              paddingVertical: 0,
              paddingHorizontal: 12,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
            }}
          >
            <Icon name="folder" size={14} color={C.secondary} />
            <Text
              style={{
                fontSize: fontSizes.secondary,
                color: C.text,
                fontWeight: fontWeights.medium,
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
            ...sheetStyle(16, true),
            paddingHorizontal: 14,
            paddingVertical: 10,
            gap: 4,
          }}
        >
          <Text
            style={{ fontSize: fontSizes.small, color: C.muted, fontWeight: fontWeights.medium }}
          >
            {tr('You')}
          </Text>
          <Text style={[{ ...bodyTextStyle, color: C.text }, { userSelect: 'text' }]}>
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
            style={{ fontSize: fontSizes.small, color: C.muted, fontWeight: fontWeights.medium }}
          >
            {tr('Assistant')}
          </Text>
          <Text style={[{ ...bodyTextStyle, color: C.text }, { userSelect: 'text' }]}>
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
            surface="filled"
            fill={C.card}
            accessibilityLabel={label}
            onPress={() => owner.togglePreviewIndex(item().index)}
            style={{
              height: 30,
              paddingHorizontal: 10,
              borderRadius: radius(8),
              backgroundColor: C.card,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <Icon name={expanded() ? 'down' : 'right'} size={13} color={C.muted} />
            <Icon name="code" size={13} color={C.secondary} />
            <Text
              style={{
                fontSize: fontSizes.small,
                color: C.secondary,
                fontWeight: fontWeights.medium,
              }}
            >
              {label}
            </Text>
            <Text style={{ ...singleLineText, flex: 1, fontSize: fontSizes.small, color: C.muted }}>
              {display().snippet}
            </Text>
          </Button>
          <If when={expanded()}>
            <View
              style={{
                backgroundColor: C.card,
                borderRadius: radius(8),
                padding: 10,
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
              }}
            >
              <Text
                style={[
                  { ...codeTextStyle, fontSize: fontSizes.small, color: C.secondary },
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
        <Text style={{ ...captionTextStyle, color: C.muted }}>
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
        borderRadius: terminal ? radius(8) : controlWellRadius(radius(PILL), 2),
        backgroundColor: terminal ? C.card : ink(0.055),
        alignSelf: 'flex-start',
      }}
    >
      <Button
        surface={owner.toolFilter() === 'all' ? 'bare' : 'subtle'}
        selected={owner.toolFilter() === 'all'}
        disabled={owner.actionBusy()}
        accessibilityLabel={tr('All tools')}
        onPress={() => {
          if (!owner.actionBusy()) owner.toolFilter.set('all');
        }}
        style={{
          height: touch ? 32 : 26,
          paddingHorizontal: 11,
          borderRadius: terminal ? radius(6) : radius(PILL),
          flexDirection: 'row',
          alignItems: 'center',
          backgroundColor: 'transparent',
          ...(owner.toolFilter() === 'all' ? segmentedThumbStyle() : {}),
        }}
      >
        <Text
          style={{
            fontSize: fontSizes.small,
            fontWeight: owner.toolFilter() === 'all' ? fontWeights.medium : fontWeights.regular,
            color: owner.toolFilter() === 'all' ? C.text : C.secondary,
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
              surface={active() ? 'bare' : 'subtle'}
              selected={active()}
              disabled={owner.actionBusy()}
              accessibilityLabel={spec().label}
              onPress={() => {
                if (!owner.actionBusy()) owner.toolFilter.set(kind());
              }}
              style={{
                height: touch ? 32 : 26,
                paddingHorizontal: 11,
                borderRadius: terminal ? radius(6) : radius(PILL),
                flexDirection: 'row',
                alignItems: 'center',
                backgroundColor: 'transparent',
                ...(active() ? segmentedThumbStyle() : {}),
              }}
            >
              <Text
                style={{
                  fontSize: fontSizes.small,
                  fontWeight: active() ? fontWeights.medium : fontWeights.regular,
                  color: active() ? C.text : C.secondary,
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
          backgroundColor: searchFocused() ? C.background : C.surface,
          borderWidth: lineWidth(),
          borderColor: searchFocused() ? ink(isDark() ? 0.32 : 0.24) : C.line,
          borderRadius: inputBorderRadius(),
          ...controlShadow(),
          ...interactiveTransition(),
        }}
      >
        <Icon name="search" size={14} color={searchFocused() ? C.text : C.muted} />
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
            color: C.text,
            placeholderColor: C.muted,
            backgroundColor: 'transparent',
            borderWidth: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            ...inputTextStyle,
            ...(touch || terminal ? {} : { fontSize: fontSizes.secondary, lineHeight: 18 }),
          }}
        />
        <If when={Boolean(owner.searchDraft())}>
          <Button
            surface="subtle"
            disabled={owner.actionBusy()}
            accessibilityLabel={tr('Clear search')}
            onPress={owner.clearSearch}
            style={{
              width: 22,
              height: 22,
              borderRadius: radius(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="close" size={12} color={C.muted} />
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
        {...dropdownMotionProps('bottom', 'end')}
        style={{ flexShrink: 0 }}
        popupStyle={{ ...floatingStyle(), width: 280, padding: 12, gap: 10 }}
        trigger={
          <Button
            testID="import-filters-button"
            surface="subtle"
            disabled={owner.actionBusy()}
            selected={owner.filterPopoverOpen() || owner.hasActiveFilters()}
            accessibilityLabel={tr('Filters')}
            style={{
              ...controlStyle(),
              minHeight: touch ? 36 : 30,
              height: touch ? 36 : 30,
              paddingVertical: 0,
              paddingHorizontal: 10,
              borderWidth: lineWidth(),
              borderColor: owner.hasActiveFilters() ? C.line : C.lineSoft,
              backgroundColor: owner.hasActiveFilters() ? stateLayer('selected') : 'transparent',
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <Icon name="filter" size={14} color={owner.hasActiveFilters() ? C.text : C.secondary} />
            <Text
              style={{
                fontSize: fontSizes.secondary,
                color: owner.hasActiveFilters() ? C.text : C.secondary,
                fontWeight: owner.hasActiveFilters() ? fontWeights.medium : fontWeights.regular,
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
                  backgroundColor: C.accent,
                }}
              />
            </If>
          </Button>
        }
      >
        <View style={{ gap: 6 }}>
          <Text style={menuLabelStyle()}>{tr('Project folder')}</Text>
          <Scroll style={{ maxHeight: 200 }}>
            <View style={{ gap: 2 }}>
              <Button
                surface="subtle"
                selected={owner.cwdFilter() === null}
                accessibilityLabel={tr('All folders')}
                onPress={owner.clearCwdFilter}
                style={{
                  ...menuRowStyle(),
                  width: '100%',
                  justifyContent: 'space-between',
                }}
              >
                <Text style={{ fontSize: fontSizes.secondary, color: C.text }}>
                  {tr('All folders')}
                </Text>
                <If when={owner.cwdFilter() === null}>
                  <Icon name="check" size={14} color={C.accent} />
                </If>
              </Button>
              <Each of={owner.projects()} key={(project) => project.id}>
                {(project) => {
                  const active = () => owner.cwdFilter() === project().path;
                  return (
                    <Button
                      surface="subtle"
                      selected={active()}
                      accessibilityLabel={project().name}
                      onPress={() => owner.selectProjectCwd(project().path)}
                      style={{
                        ...menuRowStyle(),
                        width: '100%',
                        justifyContent: 'space-between',
                      }}
                    >
                      <Text
                        style={{
                          ...singleLineText,
                          flex: 1,
                          fontSize: fontSizes.secondary,
                          color: C.text,
                        }}
                      >
                        {project().name}
                      </Text>
                      <If when={active()}>
                        <Icon name="check" size={14} color={C.accent} />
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
              color: C.text,
              placeholderColor: C.muted,
              backgroundColor: C.background,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              borderRadius: inputBorderRadius(),
              ...inputTextStyle,
              fontSize: fontSizes.small,
            }}
            focusStyle={{ borderColor: C.line }}
          />
        </View>
        <View style={{ height: lineWidth(), backgroundColor: C.lineSoft }} />
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
          }}
        >
          <Text style={{ fontSize: fontSizes.secondary, color: C.text }}>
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
            surface="filled"
            fill={C.card}
            disabled={owner.actionBusy()}
            accessibilityLabel={tr('Clear folder filter')}
            tooltip={textTooltip(() => owner.cwdFilter() ?? '')}
            onPress={owner.clearCwdFilter}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(PILL),
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
            }}
          >
            <Icon name="folder" size={12} color={C.secondary} />
            <Text style={{ fontSize: fontSizes.small, color: C.secondary }}>
              {pathBasename(owner.cwdFilter()!)}
            </Text>
            <Icon name="close" size={11} color={C.muted} />
          </Button>
        </If>
        <If when={owner.includeArchived()}>
          <Button
            surface="filled"
            fill={C.card}
            disabled={owner.actionBusy()}
            accessibilityLabel={tr('Disable include archived')}
            onPress={() => owner.includeArchived.set(false)}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(PILL),
              backgroundColor: C.card,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 5,
            }}
          >
            <Text style={{ fontSize: fontSizes.small, color: C.secondary }}>
              {tr('Include archived')}
            </Text>
            <Icon name="close" size={11} color={C.muted} />
          </Button>
        </If>
        <Button
          surface="subtle"
          disabled={owner.actionBusy()}
          accessibilityLabel={tr('Clear filters')}
          onPress={owner.clearAllFilters}
          style={{
            height: 24,
            paddingHorizontal: 8,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Text style={{ fontSize: fontSizes.small, color: C.muted }}>{tr('Clear')}</Text>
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
        borderRightWidth: owner.narrowLayout() ? 0 : lineWidth(),
        borderRightColor: C.lineSoft,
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
              <Text style={{ ...captionTextStyle, color: C.muted, textAlign: 'center' }}>
                {owner.catalogError() || tr('No matching conversations.')}
              </Text>
              <If when={Boolean(owner.searchText()) || owner.hasActiveFilters()}>
                <ActionButton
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
                        ...sectionHeaderTextStyle(),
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
                            surface="subtle"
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
                              borderRadius: radius(8),
                              flexDirection: 'column',
                              alignItems: 'stretch',
                              gap: 3,
                              ...(active() ? selectedRowStyle() : {}),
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
                                  ...singleLineText,
                                  flex: 1,
                                  fontSize: fontSizes.secondary,
                                  fontWeight: active() ? fontWeights.medium : fontWeights.regular,
                                  color: C.text,
                                }}
                              >
                                {item().entry.title || tr('Untitled conversation')}
                              </Text>
                              <If when={Boolean(item().entry.importedSessionId)}>
                                <View
                                  style={{
                                    backgroundColor: C.cardRaised,
                                    borderRadius: radius(4),
                                    paddingHorizontal: 6,
                                    paddingVertical: 1,
                                    flexShrink: 0,
                                  }}
                                >
                                  <Text
                                    style={{
                                      fontSize: fontSizes.micro,
                                      color: C.muted,
                                      fontWeight: fontWeights.medium,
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
                                  ...singleLineText,
                                  flex: 1,
                                  fontSize: fontSizes.small,
                                  color: C.muted,
                                }}
                              >
                                {subtitle()}
                              </Text>
                              <If when={isValidRelativeTimestamp(item().entry.updatedAt)}>
                                <Text
                                  style={{
                                    fontSize: fontSizes.small,
                                    color: C.muted,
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
                  <Text style={{ ...captionTextStyle, color: C.danger, textAlign: 'center' }}>
                    {owner.loadMoreError()}
                  </Text>
                  <ActionButton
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
              <Text style={{ ...captionTextStyle, color: C.muted }}>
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
                  <Text style={{ ...captionTextStyle, color: C.danger, textAlign: 'center' }}>
                    {owner.previewError() || tr('Could not load conversation preview.')}
                  </Text>
                  <If when={Boolean(owner.previewErrorDetail())}>
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: C.muted,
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
                  borderBottomWidth: lineWidth(),
                  borderBottomColor: C.lineSoft,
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
                    color: C.text,
                    placeholderColor: C.muted,
                    backgroundColor: 'transparent',
                    borderWidth: lineWidth(),
                    borderColor: 'transparent',
                    borderRadius: radius(8),
                    ...titleTextStyle,
                  }}
                  focusStyle={{
                    borderColor: C.line,
                    backgroundColor: C.background,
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
                      fontSize: fontSizes.small,
                      color: C.secondary,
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
                      tooltip={textTooltip(() => currentPreview()!.cwd ?? '')}
                      style={{
                        ...singleLineText,
                        flex: 1,
                        fontSize: fontSizes.small,
                        color: C.muted,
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
                      <ActionButton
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
                  borderTopWidth: lineWidth(),
                  borderTopColor: C.lineSoft,
                }}
              >
                <Button
                  testID="import-workspace-button"
                  surface="subtle"
                  disabled={owner.actionBusy()}
                  accessibilityLabel={tr('Target workspace')}
                  tooltip={textTooltip(
                    () => owner.targetWorkspacePath() ?? tr('Choose workspace…'),
                  )}
                  onPress={owner.openWorkspaceChooser}
                  style={{
                    ...controlStyle(),
                    minHeight: touch ? 36 : 28,
                    height: touch ? 36 : 28,
                    paddingVertical: 0,
                    paddingHorizontal: 10,
                    borderWidth: lineWidth(),
                    borderColor: C.lineSoft,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    flexShrink: 1,
                    minWidth: 0,
                    maxWidth: 340,
                  }}
                >
                  <Icon name="folder" size={14} color={C.secondary} />
                  <Text style={{ fontSize: fontSizes.small, color: C.muted }}>
                    {tr('Workspace')}
                  </Text>
                  <Text
                    style={{
                      ...singleLineText,
                      flexShrink: 1,
                      fontSize: fontSizes.secondary,
                      color: owner.targetWorkspacePath() ? C.text : C.muted,
                      fontWeight: fontWeights.medium,
                    }}
                  >
                    {owner.targetWorkspacePath()
                      ? pathBasename(owner.targetWorkspacePath()!)
                      : tr('Choose workspace…')}
                  </Text>
                  <Icon name="down" size={12} color={C.muted} />
                </Button>

                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  <If
                    when={Boolean(item()?.entry.importedSessionId)}
                    else={
                      <ActionButton
                        label={owner.importing() ? tr('Importing…') : tr('Import & Open')}
                        tone="primary"
                        disabled={!owner.canImportCopy()}
                        onPress={() => void owner.runImportCopy()}
                      />
                    }
                  >
                    <ActionButton
                      label={owner.importing() ? tr('Importing…') : tr('Import new copy')}
                      tone="quiet"
                      disabled={!owner.canImportCopy()}
                      onPress={() => void owner.runImportCopy()}
                    />
                    <ActionButton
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
              <Text style={{ ...captionTextStyle, color: C.danger, textAlign: 'center' }}>
                {owner.sourcesError()}
              </Text>
              <ActionButton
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
                  <Text style={{ ...captionTextStyle, color: C.muted }}>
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
                        surface="subtle"
                        disabled={owner.loadingSources() || owner.busy()}
                        accessibilityLabel={tr('Remove source {name}', { name: source().name })}
                        onPress={() => void owner.removeSource(source().id)}
                        style={{
                          width: 28,
                          height: 28,
                          borderRadius: radius(8),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon name="trash" size={14} color={C.muted} />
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
                        <Text style={{ fontSize: fontSizes.small, color: C.muted }}>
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
                            color: C.text,
                            placeholderColor: C.muted,
                            backgroundColor: C.background,
                            borderWidth: lineWidth(),
                            borderColor: C.lineSoft,
                            borderRadius: inputBorderRadius(),
                            ...inputTextStyle,
                            fontSize: fontSizes.small,
                          }}
                          focusStyle={{ borderColor: C.line }}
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
                  <Text style={{ ...captionTextStyle, color: C.danger, textAlign: 'center' }}>
                    {owner.sourcesError()}
                  </Text>
                  <ActionButton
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
                    <Icon name="folderOpen" size={24} color={C.muted} />
                    <Text
                      style={{
                        fontSize: fontSizes.body,
                        fontWeight: fontWeights.medium,
                        color: C.text,
                      }}
                    >
                      {tr('No conversation sources found')}
                    </Text>
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: C.muted,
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
                    borderBottomWidth: lineWidth(),
                    borderBottomColor: C.lineSoft,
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
                      subscribe: (input) => owner.host.subscribe('agent', 'fileCandidates', input),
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
