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
import type { InteractionRequest } from '../../../../packages/plugin-sdk/src/generated/runtime';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

type Request = Extract<InteractionRequest, { kind: 'client_capability' }>;
// The Agent's response gate accepts these exact producer-owned Computer capabilities.
// It never turns a generic capability request into a broad client grant.
export function computerCapability(request: Request): boolean {
  const target = request.target;
  const basis = request.basis;
  const binding = basis?.binding;
  if (!basis || !binding) return false;
  return (
    Number.isSafeInteger(basis.boundaryRevision) &&
    basis.boundaryRevision >= 0 &&
    typeof binding.id === 'string' &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(binding.id) &&
    binding.id !== '00000000-0000-0000-0000-000000000000' &&
    Number.isSafeInteger(binding.permissionEpoch) &&
    binding.permissionEpoch >= 0 &&
    target.providerId === 'maka_workspace_computer' &&
    target.contractId === 'maka_workspace_computer_v1' &&
    target.serverId === 'maka_workspace_computer' &&
    target.toolName === 'Browser' &&
    ((target.capability === 'computer_audio' && target.scope.kind === 'capability') ||
      ((target.capability === 'browser' ||
        target.capability === 'browser_download' ||
        target.capability === 'browser_upload') &&
        target.scope.kind === 'browser_origin') ||
      (target.capability === 'browser_history' && target.scope.kind === 'browser_profile'))
  );
}
export function CapabilityRequest(props: {
  request: Request;
  sessionId: string;
  showSessionId?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const bodyStyle = () => ({ fontSize: FONT_SIZES.body, lineHeight: theme().terminal ? 16 : 24 });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const codeStyle = () => ({
    fontFamily: 'monospace' as const,
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  return (
    <View style={{ gap: 16 }}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'flex-start',
          gap: 12,
          padding: 16,
          backgroundColor: theme().surfaces.inline.background,
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 12),
        }}
      >
        <Icon name="shield" color={resolveSurfaceStatusForeground(theme(), 'inline', 'warning')} />
        <View style={{ flex: 1, minWidth: 0, gap: 8 }}>
          <Text
            style={{
              ...bodyStyle(),
              color: theme().surfaces.inline.foregrounds.text,
              fontWeight: FONT_WEIGHTS.medium,
            }}
          >
            {computerCapability(props.request)
              ? props.request.target.capability === 'computer_audio'
                ? tr('Computer output audio for this session')
                : props.request.target.capability === 'browser_history'
                  ? tr('Browsing history for this browser profile')
                  : props.request.target.capability === 'browser_upload'
                    ? tr('Browser file uploads for this session')
                    : props.request.target.capability === 'browser_download'
                      ? tr('Browser file downloads for this session')
                      : tr('Browser access for this session')
              : tr('Requested client capability')}
          </Text>
          <Text
            style={[
              { ...codeStyle(), color: theme().surfaces.inline.foregrounds.secondary },
              { userSelect: 'text' },
            ]}
          >
            {tr('{tool} · Permission boundary: {revision}', {
              tool: props.request.target.toolName,
              revision:
                props.request.basis?.boundaryRevision != null
                  ? String(props.request.basis.boundaryRevision)
                  : tr('unavailable'),
            })}
          </Text>
          <If when={computerCapability(props.request)}>
            <Text
              style={[
                { ...bodyStyle(), color: theme().surfaces.inline.foregrounds.secondary },
                { userSelect: 'text' },
              ]}
            >
              {props.request.target.capability === 'computer_audio'
                ? tr(
                    "This allows the requesting tool to record audio played by the computer. The grant lasts for this session's current permission boundary.",
                  )
                : props.request.target.capability === 'browser_history'
                  ? tr(
                      "Allow this tool to read the selected browser profile's browsing history for this session. Page access, downloads, and other browser profiles need separate permission. Reconnecting the browser requires permission again.",
                    )
                  : props.request.target.capability === 'browser_upload'
                    ? tr(
                        "This allows the requesting tool to upload files to the displayed browser origin. File access, browser page access and file downloads require separate permissions. The grant lasts for this session's current permission boundary.",
                      )
                    : props.request.target.capability === 'browser_download'
                      ? tr(
                          "This allows the requesting tool to download files from the displayed browser origin. Browser page access is a separate permission. The grant lasts for this session's current permission boundary.",
                        )
                      : tr(
                          "This allows the requesting tool to access pages on the displayed browser origin. The grant lasts for this session's current permission boundary.",
                        )}
            </Text>
          </If>
        </View>
      </View>
      <View style={{ gap: 8 }}>
        <Text style={{ ...captionStyle(), color: theme().surfaces.panel.foregrounds.muted }}>
          {tr('Scope')}
        </Text>
        <Text
          style={[
            { ...bodyStyle(), color: theme().surfaces.panel.foregrounds.secondary },
            { userSelect: 'text' },
          ]}
        >
          {props.request.target.scope.kind === 'browser_profile'
            ? tr('Browser profile: {browser}', {
                browser: props.request.target.scope.browserId,
              })
            : props.request.target.scope.kind === 'browser_origin'
              ? tr('Browser origin: {origin}', {
                  origin: props.request.target.scope.origin,
                })
              : props.request.target.scope.kind === 'mcp_tool'
                ? tr('Only {server} · {tool}', {
                    server: props.request.target.scope.serverId,
                    tool: props.request.target.scope.toolName,
                  })
                : tr('Applies to this capability within the current permission boundary.')}
        </Text>
      </View>
      <If when={!computerCapability(props.request)}>
        <Text
          style={{
            ...bodyStyle(),
            color: resolveSurfaceStatusForeground(theme(), 'panel', 'warning'),
          }}
        >
          {tr(
            'This Host cannot answer the requested capability. The original request remains pending.',
          )}
        </Text>
      </If>
      <View
        style={{
          gap: 8,
          borderTopWidth: 1,
          borderTopColor: theme().colors.line,
          paddingTop: 16,
        }}
      >
        <Text style={{ ...captionStyle(), color: theme().surfaces.panel.foregrounds.muted }}>
          {tr('Request details')}
        </Text>
        <Each
          of={[
            ...(props.showSessionId === false ? [] : [[tr('Session'), props.sessionId]]),
            [tr('Provider'), props.request.target.providerId],
            [tr('Contract'), props.request.target.contractId],
            [tr('Server'), props.request.target.serverId],
            [tr('Tool'), props.request.target.toolName],
            [tr('Capability'), props.request.target.capability],
            [tr('Scope'), JSON.stringify(props.request.target.scope)],
            [
              tr('Permission boundary'),
              String(props.request.basis?.boundaryRevision ?? tr('unavailable')),
            ],
          ]}
        >
          {(detail) => (
            <Text
              style={[
                { ...codeStyle(), color: theme().surfaces.panel.foregrounds.secondary },
                { userSelect: 'text' },
              ]}
            >
              {`${detail()[0]}: ${detail()[1]}`}
            </Text>
          )}
        </Each>
      </View>
    </View>
  );
}
