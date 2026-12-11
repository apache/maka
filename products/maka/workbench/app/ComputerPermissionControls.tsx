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
import { C, captionTextStyle, fontWeights, inputTextStyle, lineWidth } from './ui';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';

export function PermissionRow(props: {
  name: string;
  purpose: string;
  index: number;
  ready: boolean;
  active: boolean;
  busy: boolean;
}) {
  return (
    <View
      class="flex-row gap-3 py-2"
      style={
        props.index > 0 ? { borderTopWidth: lineWidth(), borderTopColor: C.lineSoft } : undefined
      }
    >
      <View class="w-4 h-5 items-center justify-center" accessibilityElementsHidden>
        <If
          when={props.ready}
          else={<Text style={{ ...captionTextStyle, color: C.muted }}>{props.index + 1}</Text>}
        >
          <Icon name="check" color={C.success} />
        </If>
      </View>
      <View class="flex-1 min-w-0 gap-1">
        <Text style={{ ...inputTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
          {props.name}
        </Text>
        <Text style={{ ...captionTextStyle, color: C.secondary }}>{props.purpose}</Text>
        <View class="flex-row items-center gap-2">
          <If when={props.busy}>
            <LoadingIndicator />
          </If>
          <Text style={{ ...captionTextStyle, color: props.ready ? C.success : C.muted }}>
            {props.ready
              ? tr('permissionSetup.ready')
              : props.busy
                ? tr('permissionSetup.waitingForMac')
                : props.active
                  ? tr('permissionSetup.notEnabled')
                  : tr('permissionSetup.next')}
          </Text>
        </View>
      </View>
    </View>
  );
}
