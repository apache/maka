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

import { cleanup, effect, lifecycle, nativeComponent, signal, View } from 'nsh';
import type { LoginEvent } from '../../../../../../plugins/application/channel-access/contract';
import { watchHost } from '../../bridge';
import { activeHostInfo, showToast } from '../../state/hostPool';
import { tr } from '../../locale';
import { GroupRow, InsetGroup } from '../../ui';
import type { SettingsPageProps } from './SettingsForm';

const LoginQr = nativeComponent<{ content: string }, { error: {} }>('MakaLoginQr', {
  props: ['content'],
  events: ['error'],
});
export interface LoginSession {
  accountId: string;
  generation: number;
  connection: number;
}
export function WechatLogin(props: SettingsPageProps & { session: LoginSession }) {
  const { accountId, generation, connection } = props.session;
  const state = signal<'loading' | 'waiting' | 'scanned' | 'failed' | 'expired'>('loading');
  const qr = signal('');
  let timer: ReturnType<typeof setTimeout> | undefined;
  let stop: (() => void) | undefined;
  const close = () => {
    stop?.();
    stop = undefined;
    clearTimeout(timer);
    qr.set('');
  };
  const fail = (expired = false) => {
    close();
    state.set(expired ? 'expired' : 'failed');
  };
  const active = () =>
    props.active?.() !== false &&
    lifecycle() === 'active' &&
    activeHostInfo(props.rootId)?.generation === connection;
  if (active()) {
    stop = watchHost<LoginEvent>(
      props.rootId,
      connection,
      'wechat:' + crypto.randomUUID(),
      'wechatLogin',
      { accountId, generation },
      (event) => {
        if (!active()) return fail();
        switch (event.status) {
          case 'waiting': {
            const remaining = event.expiresAt - Date.now();
            if (remaining <= 0) return fail(true);
            timer = setTimeout(() => fail(true), remaining);
            qr.set(event.qrContent);
            state.set('waiting');
            break;
          }
          case 'scanned':
            qr.set('');
            state.set('scanned');
            break;
          case 'confirmed':
            close();
            showToast(tr('Connected'));
            props.onBack();
            break;
          default:
            fail(event.status === 'expired');
        }
      },
      () => fail(),
      undefined,
      'channelAccess',
    );
  }
  effect(() => {
    if (!active()) fail();
  });
  cleanup(close);
  const labels = {
    loading: 'Loading…',
    waiting: 'Scan with WeChat',
    scanned: 'Confirm in WeChat',
    expired: 'Expired',
    failed: 'Connection failed',
  } as const;
  return (
    <InsetGroup header={tr('Sign in to WeChat')}>
      <GroupRow title={tr(labels[state()])} multiline />
      <If when={qr()}>
        {(content) => (
          <View style={{ alignItems: 'center', paddingVertical: 16 }}>
            <LoginQr
              content={content()}
              onError={() => fail()}
              style={{ width: 224, height: 224 }}
            />
          </View>
        )}
      </If>
      <GroupRow
        title={tr(state() === 'failed' || state() === 'expired' ? 'Back' : 'Cancel')}
        tone="primary"
        onPress={() => {
          close();
          props.onBack();
        }}
      />
    </InsetGroup>
  );
}
