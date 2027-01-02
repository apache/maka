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

import { platform, Scroll, Text, View } from 'nsh';
import type {
  AppliedRole,
  AgentBackendPreference,
} from '../../../../packages/plugin-sdk/src/index.js';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsButton } from './SettingsPage';
import { tr } from './locale';
import { FONT_SIZES, useResolvedTheme } from '@maka-agent/ui';

const detailCaptionStyle = () => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
});

function formatBackend(
  backend: AgentBackendPreference | null | undefined,
  label?: string | null,
  sourceName?: string | null,
): string {
  if (!backend && !label) return tr('Follow default');
  const thinking =
    backend?.kind === 'model' ? backend.thinkingLevel : backend?.selection.settings.thinkingLevel;
  if (label) {
    return [label, sourceName, thinking].filter(Boolean).join(' · ');
  }
  if (!backend) return tr('Follow default');
  return backend.kind === 'model'
    ? [backend.modelId, thinking].filter(Boolean).join(' · ')
    : [
        backend.selection.settings.model ??
          backend.selection.settings.runtime ??
          backend.selection.executor,
        thinking,
      ]
        .filter(Boolean)
        .join(' · ');
}

function formatBoundaries(role: AppliedRole): string {
  const parts: string[] = [];
  if (role.permissions === 'read_only') parts.push(tr('Read-only'));
  else if (role.permissions === 'workspace_write') parts.push(tr('Workspace write'));
  if (role.workspace === 'worktree') parts.push(tr('Worktree'));
  if (role.skills?.length) parts.push(`${tr('Skills')}: ${role.skills.join(', ')}`);
  return parts.join(' · ');
}

export function AppliedRoleDetails(props: {
  role: AppliedRole;
  backend?: AgentBackendPreference | null;
}) {
  const boundaries = () => formatBoundaries(props.role);
  return (
    <View style={{ gap: 8 }}>
      <Text
        style={{
          ...detailCaptionStyle(),
          color: useResolvedTheme().surfaces.modal.foregrounds.text,
        }}
      >
        {props.role.name} (@{props.role.slug})
      </Text>
      <If when={!!props.role.description}>
        <Text
          style={{
            ...detailCaptionStyle(),
            color: useResolvedTheme().surfaces.modal.foregrounds.secondary,
          }}
        >
          {props.role.description}
        </Text>
      </If>
      <Text
        style={{
          ...detailCaptionStyle(),
          color: useResolvedTheme().surfaces.modal.foregrounds.text,
        }}
      >
        {tr('Role backend')}:{' '}
        {formatBackend(props.role.backend, props.role.backendLabel, props.role.backendSourceName)}
      </Text>
      <Text
        style={{
          ...detailCaptionStyle(),
          color: useResolvedTheme().surfaces.modal.foregrounds.text,
        }}
      >
        {tr('Current model')}: {formatBackend(props.backend)}
      </Text>
      <If when={!!boundaries()}>
        <Text
          style={{
            ...detailCaptionStyle(),
            color: useResolvedTheme().surfaces.modal.foregrounds.secondary,
          }}
        >
          {boundaries()}
        </Text>
      </If>
      <If when={!!(props.role.instruction ?? '').trim()}>
        <Text
          style={{
            ...detailCaptionStyle(),
            color: useResolvedTheme().surfaces.modal.foregrounds.muted,
          }}
        >
          {tr('Role instruction')}
        </Text>
        <Text
          style={[
            { ...detailCaptionStyle(), color: useResolvedTheme().surfaces.modal.foregrounds.text },
            { userSelect: 'text' },
          ]}
        >
          {props.role.instruction}
        </Text>
      </If>
    </View>
  );
}

export function AppliedRoleDialog(props: {
  role: AppliedRole;
  backend?: AgentBackendPreference | null;
  edit?(slug: string, location?: AppliedRole['location']): void;
  close(): void;
}) {
  return (
    <ModalDialog size="form" dismissOnBackdrop onCancel={props.close}>
      <DialogHeader title={tr('Applied role')} trailing={<DialogClose onPress={props.close} />} />
      <Scroll style={{ flexShrink: 1, minHeight: 0 }}>
        <AppliedRoleDetails role={props.role} backend={props.backend} />
      </Scroll>
      <If when={!!props.edit}>
        <DialogFooter>
          <SettingsButton
            label={tr('Edit role')}
            onPress={() => {
              props.close();
              props.edit!(props.role.slug, props.role.location);
            }}
          />
        </DialogFooter>
      </If>
    </ModalDialog>
  );
}
