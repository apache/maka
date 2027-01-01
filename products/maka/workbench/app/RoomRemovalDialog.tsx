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

import { cleanup, Scroll, signal, Text } from 'nsh';
import { Checkbox } from 'nsh/base';
import { ChoiceIndicator } from './ChoiceIndicator';
import { useHost, type Output } from './host';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { roomResult } from './roomMessage';
import {
  Button,
  FONT_SIZES,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

export type RoomRemoval =
  | { action: 'remove'; confirmedMemberIds: string[] }
  | { action: 'remove_keep_members' };

type RoomManageOutput = Output<'agent', 'roomManage'>;

export function RoomRemovalDialog(props: {
  sessionId: string;
  title: string;
  busy: boolean;
  error: string;
  onCancel(): void;
  onConfirm(removal: RoomRemoval): void;
}) {
  const host = useHost();
  const theme = () => useResolvedTheme();
  const bodyStyle = () => ({ fontSize: FONT_SIZES.body, lineHeight: theme().terminal ? 16 : 24 });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const dangerColor = () => resolveSurfaceStatusForeground(theme(), 'modal', 'danger');
  const preview = signal<Extract<RoomManageOutput, { kind: 'removal_preview' }> | null>(null);
  const previewError = signal('');
  const keepMembers = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  void host
    .control('roomManage', { sessionId: props.sessionId, action: { kind: 'preview_removal' } })
    .then(({ reply }) => {
      if (!alive) return;
      const result = roomResult<RoomManageOutput>(reply);
      if (result.kind !== 'removal_preview') throw new Error(result.kind);
      preview.set(result);
    })
    .catch((reason) => {
      if (alive) previewError.set(reason instanceof Error ? reason.message : String(reason));
    });
  const confirm = () => {
    const current = preview();
    if (!current || props.busy) return;
    props.onConfirm(
      keepMembers()
        ? { action: 'remove_keep_members' }
        : { action: 'remove', confirmedMemberIds: current.exclusiveSessionIds },
    );
  };
  return (
    <ModalDialog
      size="alert"
      role="alertdialog"
      accessibilityLabel={tr('Delete room')}
      onCancel={() => {
        if (!props.busy) props.onCancel();
      }}
    >
      <Scroll style={{ flexShrink: 1, minHeight: 0 }} contentStyle={{ gap: 12 }}>
        <DialogHeader
          title={tr('Delete “{title}” and its messages?', { title: props.title })}
          wrapTitle
        />
        <If when={!preview() && !previewError()}>
          <LoadingIndicator />
        </If>
        <If when={preview()?.externalHumanCount}>
          <Text style={{ ...bodyStyle(), color: theme().surfaces.modal.foregrounds.secondary }}>
            {tr('Others collaborating in this room ({count})', {
              count: preview()!.externalHumanCount,
            })}
          </Text>
        </If>
        <If when={preview()?.exclusiveSessionIds.length}>
          <If when={!keepMembers()}>
            <Text style={{ ...bodyStyle(), color: dangerColor() }}>
              {tr('Room agents that will also be deleted ({count})', {
                count: preview()!.exclusiveSessionIds.length,
              })}
            </Text>
          </If>
          <Checkbox
            accessibilityLabel={tr('Keep room agents in Conversations')}
            checked={keepMembers()}
            disabled={props.busy}
            indicator={
              <ChoiceIndicator kind="checkbox" checked={keepMembers()} disabled={props.busy} />
            }
            onChange={() => keepMembers.set(!keepMembers())}
            style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}
          >
            <Text
              style={{ ...bodyStyle(), flex: 1, color: theme().surfaces.modal.foregrounds.text }}
            >
              {tr('Keep room agents in Conversations')}
            </Text>
          </Checkbox>
        </If>
        <If when={previewError() || props.error}>
          <Text style={{ ...captionStyle(), color: dangerColor() }}>
            {previewError() || props.error}
          </Text>
        </If>
      </Scroll>
      <DialogFooter>
        <Button
          emphasis="quiet"
          label={tr('Cancel')}
          autoFocus
          onPress={props.onCancel}
          disabled={props.busy}
        />
        <Button
          emphasis="default"
          tone="danger"
          label={tr('Delete')}
          accessibilityLabel={tr('Confirm delete room')}
          onPress={confirm}
          disabled={props.busy || !preview()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
