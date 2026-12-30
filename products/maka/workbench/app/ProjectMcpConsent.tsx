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

import { inputAction, Scroll, Text, View } from 'nsh';
import { InlineCallout } from './Feedback';
import {
  ActionButton,
  bodyTextStyle,
  C,
  captionTextStyle,
  fontWeights,
  lineWidth,
  sheetStyle,
  singleLineText,
} from './ui';
import { tr } from './locale';
import type { ComposerProjectMcp as Owner } from '../../../../packages/plugin-sdk/src/composer-view.js';

/**
 * Decision card shown in the approval slot above the composer when a workspace MCP config
 * needs explicit trust. Standalone error/notice states without an active proposal surface
 * via ComposerShelf.
 */
export function ProjectMcp(props: { owner: Owner }) {
  const owner = props.owner;
  const resuming = () => Boolean(owner.resuming?.());
  const pendingAction = () =>
    owner.pendingAction ? owner.pendingAction() : owner.pending() ? 'trust' : null;
  return (
    <Each of={owner.proposal() ? [owner.proposal()!] : []} key={(proposal) => proposal.revision}>
      {(proposal) => (
        <View style={{ paddingBottom: 8 }}>
          <View style={sheetStyle(12)}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 12,
                paddingHorizontal: 14,
                paddingTop: 11,
                paddingBottom: 9,
                borderBottomWidth: lineWidth(),
                borderBottomColor: C.lineSoft,
              }}
            >
              <Text
                style={{
                  ...bodyTextStyle,
                  color: C.text,
                  fontWeight: fontWeights.medium,
                  flexShrink: 0,
                }}
              >
                {tr('Trust project MCP configuration?')}
              </Text>
              <Text
                style={[
                  {
                    ...captionTextStyle,
                    color: C.muted,
                    flexShrink: 1,
                    minWidth: 0,
                    textAlign: 'right',
                  },
                  singleLineText,
                  { userSelect: 'text' },
                ]}
              >
                {proposal().path}
              </Text>
            </View>
            <Scroll
              accessibilityLabel={tr('MCP server configuration')}
              style={{ maxHeight: 196 }}
              contentStyle={{ paddingHorizontal: 14, paddingVertical: 10, gap: 8 }}
            >
              <Each of={proposal().servers} key={(server) => server.name}>
                {(server) => (
                  <View style={{ gap: 2 }}>
                    <View style={{ flexDirection: 'row', alignItems: 'baseline', gap: 8 }}>
                      <Text
                        style={[
                          {
                            ...captionTextStyle,
                            color: C.text,
                            fontWeight: fontWeights.medium,
                            flexShrink: 0,
                          },
                          { userSelect: 'text' },
                        ]}
                      >
                        {server().name}
                      </Text>
                      <Text
                        style={[
                          { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                          { userSelect: 'text' },
                        ]}
                      >
                        {server().launch}
                      </Text>
                    </View>
                    <If when={server().environment.length > 0}>
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {tr('Environment variables')}: {server().environment.join(', ')}
                      </Text>
                    </If>
                    <If when={server().headers.length > 0}>
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {tr('HTTP headers')}: {server().headers.join(', ')}
                      </Text>
                    </If>
                    <If when={server().readOnlyTools.length > 0}>
                      <Text style={{ ...captionTextStyle, color: C.warning }}>
                        {tr('Tools declared read-only')}: {server().readOnlyTools.join(', ')}
                      </Text>
                    </If>
                  </View>
                )}
              </Each>
              <If when={proposal().disabled.length > 0}>
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {tr('Disabled servers')}: {proposal().disabled.join(', ')}
                </Text>
              </If>
            </Scroll>
            <If when={Boolean(owner.error())}>
              <View style={{ paddingHorizontal: 14, paddingBottom: 8 }}>
                <InlineCallout tone="danger" surface="chrome" message={owner.error()} />
              </View>
            </If>
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 10,
                paddingHorizontal: 14,
                paddingTop: 9,
                paddingBottom: 11,
                borderTopWidth: lineWidth(),
                borderTopColor: C.lineSoft,
              }}
            >
              <Text style={{ ...captionTextStyle, color: C.muted, flex: 1, minWidth: 180 }}>
                {tr(
                  'Runs outside the sandbox with your user permissions. Saved until this file changes.',
                )}
              </Text>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-end',
                  gap: 8,
                  flexShrink: 0,
                }}
              >
                <ActionButton
                  tone="default"
                  fill={C.card}
                  label={resuming() ? tr('Skip & continue') : tr("Don't load")}
                  loading={pendingAction() === 'decline'}
                  disabled={owner.pending() && pendingAction() !== 'decline'}
                  onPress={inputAction(owner.decline, proposal().revision)}
                  style={{
                    borderWidth: lineWidth(),
                    borderColor: C.line,
                  }}
                />
                <ActionButton
                  tone="primary"
                  label={resuming() ? tr('Trust & continue') : tr('Trust configuration')}
                  loading={pendingAction() === 'trust'}
                  disabled={owner.pending() && pendingAction() !== 'trust'}
                  onPress={inputAction(owner.trust, proposal().revision)}
                />
              </View>
            </View>
          </View>
        </View>
      )}
    </Each>
  );
}
