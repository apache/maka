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
import type {
  SessionApprovalAnswer,
  InteractionRecord,
  Permissions,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import { CapabilityRequest } from './CapabilityRequest';
import { tr } from './locale';
import {
  FONT_SIZES,
  lookRadius,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

export function interactionPermissions(value: Permissions): string {
  const paths = value.filesystem.map(
    (rule) =>
      `${tr(rule.access === 'write' ? 'Read/write' : 'Read')} · ${tr(rule.scope === 'exact' ? 'this exact path' : 'path and descendants')}\n  ${rule.path}`,
  );
  const network =
    value.network === 'allowed'
      ? tr('Network: all destinations')
      : value.network === 'denied'
        ? tr('Network: no additional access')
        : `${tr('Network: listed destinations only')}\n${value.network.restricted.destinations.map((target) => `  ${target.host}:${target.port}`).join('\n')}`;
  return [...(paths.length ? paths : [tr('Filesystem: no additional access')]), network].join(
    '\n\n',
  );
}

function decisionSummary(answer: SessionApprovalAnswer): string {
  switch (answer.kind) {
    case 'service_approval':
      return tr('Tool call allowed');
    case 'permissions':
      return tr('Access allowed · {scope}', {
        scope:
          answer.decision.scope === 'once'
            ? tr('This call')
            : answer.decision.scope === 'run'
              ? tr('This run')
              : tr('This session'),
      });
    case 'client_capability':
      return tr('Capability allowed');
  }
}

/**
 * Returns true when a parent `session_approval` interaction is eligible for approval:
 * the child request must exist, remain open (no `outcome`), and (for `service_approval`)
 * have complete validated arguments.
 */
export function isSessionApprovalReady(
  child: InteractionRecord | null | undefined,
  serviceApprovalReady = true,
): boolean {
  return (
    !!child && !child.outcome && (child.request.kind !== 'service_approval' || serviceApprovalReady)
  );
}

export function SessionApprovalRequest(props: {
  child: InteractionRecord;
  answer: SessionApprovalAnswer;
  /** Backing host surface (defaults to `'sheet'` inside InteractionComposer; pass `'modal'` inside ModalDialog). */
  surface?: 'sheet' | 'modal' | 'panel';
}) {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'sheet';
  const bodyStyle = () => ({ fontSize: FONT_SIZES.body, lineHeight: theme().terminal ? 16 : 24 });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const request = props.child.request;
  const answer = props.answer;
  const capability = request.kind === 'client_capability' ? request : null;
  return (
    <View style={{ gap: 16 }}>
      <View
        style={{
          gap: 8,
          padding: 12,
          backgroundColor: theme().surfaces.group.background,
          borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
        }}
      >
        <Text style={{ ...captionStyle(), color: theme().surfaces.group.foregrounds.muted }}>
          {tr('Proposed child decision')}
        </Text>
        <Text
          style={[
            { ...bodyStyle(), color: theme().surfaces.group.foregrounds.text },
            { userSelect: 'text' },
          ]}
        >
          {decisionSummary(answer)}
        </Text>
        <If when={answer.kind === 'permissions'}>
          <Text
            style={[
              { ...bodyStyle(), color: theme().surfaces.group.foregrounds.text },
              { userSelect: 'text' },
            ]}
          >
            {answer.kind === 'permissions'
              ? interactionPermissions(answer.decision.permissions)
              : ''}
          </Text>
        </If>
      </View>
      <If when={capability}>
        <CapabilityRequest
          request={capability!}
          sessionId={props.child.execution.sessionId}
          showSessionId={false}
          surface={surface()}
        />
      </If>
      <If when={props.child.outcome}>
        <Text
          style={{
            ...bodyStyle(),
            color: resolveSurfaceStatusForeground(theme(), surface(), 'warning'),
          }}
        >
          {tr('The child request is already closed. Refresh the parent request.')}
        </Text>
      </If>
    </View>
  );
}
