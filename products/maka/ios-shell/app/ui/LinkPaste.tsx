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

import { nativeComponent, platform, type Signal } from 'nsh';
import { hapticSelection } from '../state/preferences';
import { spacing } from '../theme/tokens';

const PasteControl = nativeComponent<{ disabled: boolean }, { start: {}; link: { value: string } }>(
  'MakaPairingPaste',
  { props: ['disabled'], events: ['start', 'link'] },
);

export function LinkPaste(props: { link: Signal<string>; disabled: boolean }) {
  let beforePaste: string | undefined;
  return (
    <If when={platform.os === 'ios' && Number.parseInt(platform.version, 10) >= 16}>
      <PasteControl
        disabled={props.disabled}
        style={{
          height: spacing.rowMinHeight,
          marginHorizontal: spacing.pageX,
          marginVertical: 8,
        }}
        onStart={() => {
          beforePaste = props.link();
        }}
        onLink={({ value }) => {
          if (props.disabled || props.link() !== beforePaste) return;
          beforePaste = undefined;
          const next = value.trim();
          if (!next) return;
          hapticSelection(props.link(), next);
          props.link.set(next);
        }}
      />
    </If>
  );
}
