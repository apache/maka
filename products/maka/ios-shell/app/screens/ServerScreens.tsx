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

import { Scroll, token, View } from 'nsh';
import { NavPage } from 'nsh/base';
import { MirrorBrowser } from '../../../../../plugins/shared/MirrorBrowser';
import { ServerEnrollmentForm } from '../../../../../plugins/shared/ServerEnrollmentForm';
import type { SessionRef } from '../../../../../plugins/shared/makaServer';
import { readMirror } from '../bridge';
import { tr } from '../locale';
import { configureServer, hostById } from '../state/hostPool';

export function ServerEnrollmentScreen(props: { close(): void }) {
  return (
    <NavPage title={tr('Maka Server')}>
      <Scroll style={{ flex: 1 }} contentStyle={{ padding: 16 }}>
        <ServerEnrollmentForm
          color={token('foreground')}
          deviceName="Maka iPhone"
          labels={() => ({
            url: tr('Maka Server URL'),
            invite: tr('Server invite token'),
            pin: tr('Certificate SHA-256 (optional)'),
            join: tr('Join Maka Server'),
            joining: tr('Connecting…'),
          })}
          enroll={async (input) => {
            await configureServer(input);
            props.close();
          }}
        />
      </Scroll>
    </NavPage>
  );
}

export function ServerMirror(props: {
  rootId?: string;
  session(): SessionRef | null;
  open(ref: SessionRef): void;
  back?(): void;
}) {
  return (
    <View style={{ flex: 1, backgroundColor: token('canvas') }}>
      <MirrorBrowser
        read={readMirror}
        session={props.session}
        rootId={props.rootId}
        open={props.open}
        back={props.back}
        color={token('foreground')}
        secondary={token('muted-foreground')}
        hostName={(id) => hostById(id)?.hostName ?? id}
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
    </View>
  );
}
