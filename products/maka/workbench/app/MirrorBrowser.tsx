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
import { MirrorBrowser as Browser } from '../../../../plugins/shared/MirrorBrowser';
import { ServerEnrollmentForm } from '../../../../plugins/shared/ServerEnrollmentForm';
import { C, bodyTextStyle } from './ui';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { InteractionAction } from './InteractionComposer';
import { enrollServer, readMirror } from './rootClient';
import type { RootInfo, ScopedSessionRef } from './scopedRoots';

export function MirrorBrowser(props: {
  root?: RootInfo;
  selection(): ScopedSessionRef | null;
  open(ref: ScopedSessionRef): void;
  retry(): void;
  local?(): void;
  name?(id: string): string;
  search?: boolean;
}) {
  return (
    <If
      when={props.search || props.root?.mirrored}
      else={
        <View style={{ flex: 1, padding: 16, gap: 8 }}>
          <Text style={{ ...bodyTextStyle, color: C.text }}>
            {tr('The computer is unavailable.')}
          </Text>
          <InteractionAction label={tr('Retry')} onPress={props.retry} />
          <If when={props.local}>
            <InteractionAction label={tr('This computer')} onPress={props.local!} />
          </If>
        </View>
      }
    >
      <Browser
        read={readMirror}
        session={props.selection}
        rootId={props.root?.rootId}
        open={props.open}
        color={C.text}
        secondary={C.secondary}
        hostName={(id) => props.name?.(id) ?? props.root?.name ?? id}
        labels={() => ({
          title: tr('Maka Server'),
          offline: tr('Offline mirror · Read only'),
          synced: (timestamp: number) =>
            tr('Last synced {time}', { time: new Date(timestamp).toLocaleString() }),
          projects: tr('Projects'),
          sessions: tr('Conversations'),
          search: tr('Search across computers'),
          next: tr('Load more'),
          back: tr('Back'),
          retry: tr('Retry'),
          empty: tr('No mirrored conversations found.'),
          changed: tr('The mirror changed. Refresh to continue.'),
          tooLarge: tr(
            'A message exceeds the mirror page limit. Open the live conversation to read it.',
          ),
        })}
      />
    </If>
  );
}

export function MakaServerDialog(props: { close(): void; joined(): Promise<void> }) {
  return (
    <ModalDialog size="form" onCancel={props.close}>
      <DialogHeader title={tr('Maka Server')} />
      <ServerEnrollmentForm
        color={C.text}
        deviceName="Maka Workbench"
        labels={() => ({
          url: tr('Maka Server URL'),
          invite: tr('Server invite token'),
          pin: tr('Certificate SHA-256 (optional)'),
          join: tr('Join Maka Server'),
          joining: tr('Connecting…'),
        })}
        enroll={async (input) => {
          await enrollServer(input);
          await props.joined();
          props.close();
        }}
      />
      <DialogFooter>
        <InteractionAction label={tr('Close')} onPress={props.close} />
      </DialogFooter>
    </ModalDialog>
  );
}
