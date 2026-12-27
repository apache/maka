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

import { computed, signal, Text, View } from 'nsh';
import { delayed } from './delayed';
import { useHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { LOADING_DELAY_MS, LoadingIndicator } from './Loading';
import {
  extractManageMemoryError,
  formatMemoryCounts,
  formatMemoryExpiry,
  parseManageMemoryArgs,
  parseManageMemoryResult,
  shortMemoryId,
  type ManageMemoryEntry,
  type ManageMemoryLabels,
} from './memoryToolCardCore';
import {
  createToolSource,
  OriginalToolSource,
  ToolFieldDivider,
  type ToolSourceRef,
} from './ToolSource';
import { manageMemoryLabels } from './toolSessionActivity';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  codeTextStyle,
  layered,
  PILL,
  quietFocusStyle,
  radius,
} from './ui';

const LIST_PREVIEW_LIMIT = 8;

function MemoryPinnedTag() {
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 3,
        flexShrink: 0,
      }}
    >
      <Icon name="pin" size={11} color={C.accentText} />
      <Text style={[{ ...captionTextStyle, color: C.accentText }, { userSelect: 'none' }]}>
        {tr('Pinned')}
      </Text>
    </View>
  );
}

function MetaDot() {
  return (
    <Text
      accessibilityElementsHidden
      style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}
    >
      ·
    </Text>
  );
}

function MemoryListItem(props: {
  entry: ManageMemoryEntry;
  index: number;
  isLast: boolean;
  labels: ManageMemoryLabels;
}) {
  const expiry = () => formatMemoryExpiry(props.entry.expiresAt, null, props.labels);
  const sourceLabel = () =>
    props.entry.source === 'user' ? tr('Added by you') : tr('Saved by Baka');
  return (
    <View style={{ minWidth: 0 }}>
      <If when={props.index > 0}>
        <ToolFieldDivider />
      </If>
      <View
        style={{
          gap: 4,
          minWidth: 0,
          paddingTop: props.index > 0 ? 8 : 0,
          paddingBottom: props.isLast ? 0 : 8,
        }}
      >
        <Text style={[{ ...bodyTextStyle, color: C.text }, { userSelect: 'text' }]}>
          {props.entry.content}
        </Text>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 6 }}>
          <Text
            style={[
              { ...codeTextStyle, fontSize: captionTextStyle.fontSize, color: C.muted },
              { userSelect: 'text' },
            ]}
          >
            {props.entry.id}
          </Text>
          <If when={props.entry.pinned}>
            <MetaDot />
            <MemoryPinnedTag />
          </If>
          <MetaDot />
          <Text style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}>
            {sourceLabel()}
          </Text>
          <If when={expiry() !== null}>
            <MetaDot />
            <Text
              style={[
                { ...captionTextStyle, color: expiry()!.expired ? C.warning : C.muted },
                { userSelect: 'none' },
              ]}
            >
              {expiry()!.text}
            </Text>
          </If>
        </View>
      </View>
    </View>
  );
}

export function MemoryToolCard(props: {
  args: ToolSourceRef | null;
  output: ToolSourceRef | null;
  sessionId: string;
  through: number;
  original(): boolean;
  isError: boolean;
}) {
  const host = useHost();
  const argsSource = props.args
    ? createToolSource(host, props.args, props.sessionId, props.through)
    : null;
  const outputSource = props.output
    ? createToolSource(host, props.output, props.sessionId, props.through)
    : null;
  const showAllEntries = signal(false);
  const argsValue = computed(() =>
    argsSource?.complete() && !argsSource.error()
      ? argsSource.format() === 'json'
        ? argsSource.json()
        : argsSource.content()
      : null,
  );
  const outputValue = computed(() =>
    outputSource?.complete() && !outputSource.error()
      ? outputSource.format() === 'json'
        ? outputSource.json()
        : outputSource.content()
      : null,
  );
  const args = computed(() => parseManageMemoryArgs(argsValue()));
  const result = computed(() => (props.isError ? null : parseManageMemoryResult(outputValue())));
  const failureMessage = computed(() => {
    const sourceError = argsSource?.error() || outputSource?.error();
    if (sourceError) return sourceError;
    if (!props.isError && result()) return null;
    if (props.isError) return extractManageMemoryError(outputValue());
    return null;
  });
  const ready = () =>
    (!argsSource || argsSource.complete() || !!argsSource.error()) &&
    (!outputSource || outputSource.complete() || !!outputSource.error());
  const showLoading = delayed(() => !ready(), LOADING_DELAY_MS);
  const labels = () => manageMemoryLabels();
  const confirmed = () => !props.isError && result() !== null;
  const displayId = () => result()?.id ?? (args()?.id ? shortMemoryId(args()!.id!) : '');
  // Only render completion badges (Pinned / Unpinned / expiry status) after a confirmed result.
  const confirmedPinned = () => (confirmed() ? result()!.pinned : undefined);
  const showUnpinned = () =>
    confirmed() && args()?.action === 'update' && confirmedPinned() === false;
  const hasLeadingMeta = () => displayId() !== '' || confirmedPinned() === true || showUnpinned();
  const expiry = () =>
    confirmed() ? formatMemoryExpiry(result()!.expiresAt, args(), labels()) : null;
  const countsText = () => (result() ? formatMemoryCounts(result()!.counts, labels()) : '');
  const entries = () => result()?.entries ?? [];
  const visibleEntries = () =>
    showAllEntries() ? entries() : entries().slice(0, LIST_PREVIEW_LIMIT);
  const hiddenEntryCount = () => Math.max(0, entries().length - LIST_PREVIEW_LIMIT);
  const canRenderStructured = () =>
    args() !== null || result() !== null || failureMessage() !== null;

  return (
    <If
      when={props.original()}
      else={
        <If
          when={ready()}
          else={
            <If when={showLoading()}>
              <LoadingIndicator label={tr('Reading details…')} color={C.muted} />
            </If>
          }
        >
          <If
            when={canRenderStructured()}
            else={
              <View style={{ gap: 8, minWidth: 0 }}>
                <If when={argsSource !== null}>
                  <OriginalToolSource source={argsSource!} label={tr('Original arguments')} />
                </If>
                <If when={outputSource !== null}>
                  <If when={argsSource !== null}>
                    <ToolFieldDivider />
                  </If>
                  <OriginalToolSource
                    source={outputSource!}
                    label={tr('Original result')}
                    tone="output"
                  />
                </If>
              </View>
            }
          >
            <View style={{ gap: 10, minWidth: 0 }}>
              <If when={args()?.action === 'add' || args()?.action === 'update'}>
                <If when={hasLeadingMeta() || expiry() !== null}>
                  <View
                    style={{
                      flexDirection: 'row',
                      flexWrap: 'wrap',
                      alignItems: 'center',
                      gap: 8,
                      minWidth: 0,
                    }}
                  >
                    <If when={displayId() !== ''}>
                      <Text
                        style={[
                          {
                            ...codeTextStyle,
                            fontSize: captionTextStyle.fontSize,
                            color: C.muted,
                          },
                          { userSelect: 'text' },
                        ]}
                      >
                        {displayId()}
                      </Text>
                    </If>
                    <If when={confirmedPinned() === true}>
                      <If when={displayId() !== ''}>
                        <MetaDot />
                      </If>
                      <MemoryPinnedTag />
                    </If>
                    <If when={showUnpinned()}>
                      <If when={displayId() !== ''}>
                        <MetaDot />
                      </If>
                      <Text
                        style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}
                      >
                        {tr('Unpinned')}
                      </Text>
                    </If>
                    <If when={expiry() !== null}>
                      <If when={hasLeadingMeta()}>
                        <MetaDot />
                      </If>
                      <Text
                        style={[
                          { ...captionTextStyle, color: expiry()!.expired ? C.warning : C.muted },
                          { userSelect: 'none' },
                        ]}
                      >
                        {expiry()!.text}
                      </Text>
                    </If>
                  </View>
                </If>
                <If when={!!args()?.content}>
                  <Text style={[{ ...bodyTextStyle, color: C.text }, { userSelect: 'text' }]}>
                    {args()!.content!}
                  </Text>
                </If>
              </If>

              <If when={args()?.action === 'delete'}>
                <View
                  style={{
                    flexDirection: 'row',
                    flexWrap: 'wrap',
                    alignItems: 'center',
                    gap: 8,
                    minWidth: 0,
                  }}
                >
                  <Text style={[{ ...bodyTextStyle, color: C.secondary }, { userSelect: 'none' }]}>
                    {confirmed() ? tr('Memory deleted') : tr('Delete memory')}
                  </Text>
                  <If when={displayId() !== ''}>
                    <Text
                      style={[
                        {
                          ...codeTextStyle,
                          fontSize: captionTextStyle.fontSize,
                          color: C.muted,
                        },
                        { userSelect: 'text' },
                      ]}
                    >
                      {displayId()}
                    </Text>
                  </If>
                </View>
              </If>

              <If when={args()?.action === 'list' || (!args() && !!result()?.entries)}>
                <If when={!!args()?.query || args()?.pinnedOnly || countsText() !== ''}>
                  <View
                    style={{
                      flexDirection: 'row',
                      flexWrap: 'wrap',
                      alignItems: 'center',
                      gap: 8,
                      minWidth: 0,
                    }}
                  >
                    <If when={!!args()?.query}>
                      <Text
                        style={[{ ...captionTextStyle, color: C.text }, { userSelect: 'text' }]}
                      >
                        {args()!.query!}
                      </Text>
                    </If>
                    <If when={args()?.pinnedOnly === true}>
                      <If when={!!args()?.query}>
                        <MetaDot />
                      </If>
                      <Text
                        style={[
                          { ...captionTextStyle, color: C.accentText },
                          { userSelect: 'none' },
                        ]}
                      >
                        {tr('Pinned only')}
                      </Text>
                    </If>
                    <If when={countsText() !== ''}>
                      <If when={!!args()?.query || args()?.pinnedOnly === true}>
                        <MetaDot />
                      </If>
                      <Text
                        style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}
                      >
                        {countsText()}
                      </Text>
                    </If>
                  </View>
                </If>
                <If when={result() !== null}>
                  <ToolFieldDivider />
                  <If
                    when={entries().length > 0}
                    else={
                      <Text
                        style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}
                      >
                        {args()?.query || args()?.pinnedOnly
                          ? tr('No matching memories found.')
                          : tr('No Baka memories yet.')}
                      </Text>
                    }
                  >
                    <View style={{ minWidth: 0 }}>
                      <Each of={visibleEntries()} key={(entry) => entry.id}>
                        {(entry, index) => (
                          <MemoryListItem
                            entry={entry()}
                            index={index()}
                            isLast={index() === visibleEntries().length - 1}
                            labels={labels()}
                          />
                        )}
                      </Each>
                      <If when={hiddenEntryCount() > 0}>
                        <Button
                          accessibilityLabel={
                            showAllEntries()
                              ? tr('Show fewer')
                              : tr('Show {count} more', { count: hiddenEntryCount() })
                          }
                          onPress={() => showAllEntries.set(!showAllEntries())}
                          style={{
                            alignSelf: 'flex-start',
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                            minHeight: 28,
                            paddingHorizontal: 10,
                            paddingVertical: 4,
                            borderRadius: radius(PILL),
                            backgroundColor: C.cardRaised,
                            marginTop: 8,
                          }}
                          hoverStyle={{ backgroundColor: layered(C.cardRaised, 'hover') }}
                          activeStyle={{ backgroundColor: layered(C.cardRaised, 'press') }}
                          focusStyle={quietFocusStyle()}
                        >
                          <Text
                            style={[
                              { ...captionTextStyle, color: C.secondary },
                              { userSelect: 'none' },
                            ]}
                          >
                            {showAllEntries()
                              ? tr('Show fewer')
                              : tr('Show {count} more', { count: hiddenEntryCount() })}
                          </Text>
                        </Button>
                      </If>
                    </View>
                  </If>
                </If>
              </If>

              <If when={countsText() !== '' && args()?.action !== 'list' && !result()?.entries}>
                <ToolFieldDivider />
                <Text style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}>
                  {countsText()}
                </Text>
              </If>

              <If when={failureMessage() !== null}>
                <If when={args() !== null}>
                  <ToolFieldDivider />
                </If>
                <Text style={[{ ...bodyTextStyle, color: C.danger }, { userSelect: 'text' }]}>
                  {failureMessage()!}
                </Text>
              </If>
            </View>
          </If>
        </If>
      }
    >
      <If when={argsSource !== null}>
        <OriginalToolSource source={argsSource!} label={tr('Original arguments')} />
      </If>
      <If when={outputSource !== null}>
        <If when={argsSource !== null}>
          <ToolFieldDivider />
        </If>
        <OriginalToolSource source={outputSource!} label={tr('Original result')} tone="output" />
      </If>
    </If>
  );
}
