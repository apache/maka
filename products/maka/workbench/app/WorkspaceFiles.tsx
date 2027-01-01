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

import { Text, View } from 'nsh';
import {
  Button,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { type FileDrag, NativeFileTree } from './NativeFileTree';
import { Icon } from './Icon';
import { tr } from './locale';
import type { WorkspaceFilesModel } from './workspaceFileState';

export function WorkspaceFiles(props: { model: WorkspaceFilesModel; dragFile?: FileDrag }) {
  const theme = () => useResolvedTheme();
  const model = props.model;
  const mutedStatic = () =>
    resolveReadableToneForeground(theme().colors.muted, theme().surfaces.panel.background, theme());
  const mutedInteractive = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    return resolveReadableToneAcross(
      t.colors.muted,
      [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.press, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const status = () =>
    model.error() ||
    (model.items().length
      ? ''
      : !model.sessionId()
        ? tr('Select a conversation to browse its workspace.')
        : model.loading()
          ? tr('Loading files…')
          : model.query().trim()
            ? tr('No matching files.')
            : tr('This directory is empty.'));
  return (
    <View style={{ flex: 1, minHeight: 0, gap: 4 }}>
      <View
        style={{
          height: 30,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          paddingHorizontal: 6,
        }}
      >
        <Icon name="search" size={13} color={mutedStatic()} />
        <Input
          value={model.query()}
          onChange={({ value }) => model.query.set(value)}
          placeholder={tr('Search files…')}
          accessibilityLabel={tr('Search files…')}
          style={{
            ...resolveSecondaryTextStyle(theme()),
            flex: 1,
            minWidth: 0,
            color: theme().colors.text,
          }}
        />
        <If when={!!model.query()}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Clear')}
            onPress={() => model.query.set('')}
            style={{ minHeight: 0, padding: 4 }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name="close" size={13} color={mutedInteractive()} />
          </Button>
        </If>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Refresh workspace files')}
          onPress={model.refresh}
          style={{ minHeight: 0, padding: 4 }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon name="refresh" size={13} color={mutedInteractive()} />
        </Button>
      </View>
      <If
        when={Boolean(model.error()) && model.items().length === 0}
        else={
          <>
            <If when={Boolean(model.error())}>
              <InlineCallout
                tone="danger"
                message={model.error()}
                action={{ label: tr('Refresh'), onPress: model.refresh }}
              />
            </If>
            <If when={!model.error() && Boolean(status())}>
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  padding: 6,
                  color: mutedStatic(),
                }}
              >
                {status()}
              </Text>
            </If>
            <NativeFileTree
              label={tr('Files')}
              items={model.items()}
              expanded={model.expanded()}
              setExpanded={model.setExpanded}
              open={model.open}
              dragFile={props.dragFile}
              actions={model.actions}
              demand={model.demand}
              detail={(id) => (
                <If when={!!model.note(id)}>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      color: mutedStatic(),
                    }}
                  >
                    {model.note(id)}
                  </Text>
                </If>
              )}
            />
          </>
        }
      >
        <RegionEmptyError
          compact
          tone="danger"
          icon="folder"
          title={model.error()}
          retry={model.refresh}
        />
      </If>
    </View>
  );
}
