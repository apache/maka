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

import { signal, Text, View } from 'nsh';
import { Button, Input } from 'nsh/base';
import type { ServerEnrollment } from './makaServer';

export function ServerEnrollmentForm(props: {
  labels(): { url: string; invite: string; pin: string; join: string; joining: string };
  deviceName: string;
  color: string;
  enroll(input: ServerEnrollment): Promise<void>;
}) {
  const url = signal('');
  const invite = signal('');
  const pin = signal('');
  const busy = signal(false);
  const failure = signal('');
  const join = async () => {
    if (busy() || !url().trim() || !invite().trim()) return;
    busy.set(true);
    failure.set('');
    try {
      await props.enroll({
        serverUrl: url().trim(),
        inviteToken: invite().trim(),
        certSha256: pin().trim() || undefined,
        deviceName: props.deviceName,
      });
      invite.set('');
    } catch (cause) {
      failure.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      busy.set(false);
    }
  };
  return (
    <View style={{ gap: 8 }}>
      <Input
        accessibilityLabel={props.labels().url}
        placeholder={props.labels().url}
        autoCapitalize="none"
        value={url()}
        onChange={({ value }) => url.set(value)}
      />
      <Input
        accessibilityLabel={props.labels().invite}
        placeholder={props.labels().invite}
        autoCapitalize="none"
        masked
        autoComplete="off"
        value={invite()}
        onChange={({ value }) => invite.set(value)}
      />
      <Input
        accessibilityLabel={props.labels().pin}
        placeholder={props.labels().pin}
        autoCapitalize="none"
        value={pin()}
        onChange={({ value }) => pin.set(value)}
      />
      <If when={failure()}>
        <Text style={{ color: props.color }}>{failure()}</Text>
      </If>
      <Button
        accessibilityLabel={props.labels().join}
        disabled={busy() || !url().trim() || !invite().trim()}
        style={{ minHeight: 44, alignItems: 'center', justifyContent: 'center' }}
        onPress={() => void join()}
      >
        <Text style={{ color: props.color }}>
          {busy() ? props.labels().joining : props.labels().join}
        </Text>
      </Button>
    </View>
  );
}
