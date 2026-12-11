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

import { computed, signal, Text, type JSX } from 'nsh';
import { tr } from './locale';
import {
  Button,
  C,
  captionTextStyle,
  DisclosureChevron,
  isTouchIdiom,
  radius,
  readingTextStyle,
} from './ui';
import {
  userMessagePreview,
  userMessagePreviewLines,
} from '../../../../plugins/shared/userMessagePreview';

export function UserMessageBody(props: {
  text(): string;
  children: JSX.Element;
  menu?(body: JSX.Element): JSX.Element;
  onCollapse?(): void;
}) {
  const preview = computed(() => userMessagePreview(props.text()));
  const expanded = signal(false);
  const label = () => (expanded() ? tr('Collapse message') : tr('Expand message'));
  const previewBody = (
    <Text
      style={{
        ...readingTextStyle(),
        color: C.text,
        numberOfLines: userMessagePreviewLines,
        textOverflow: 'ellipsis',
      }}
    >
      {preview()}
    </Text>
  );

  return (
    <>
      <If when={preview() !== null && !expanded()} else={props.children}>
        {props.menu ? props.menu(previewBody) : previewBody}
      </If>
      <If when={preview() !== null}>
        <Button
          accessibilityLabel={label()}
          accessibilityState={{ expanded: expanded() }}
          onPress={() => {
            if (expanded()) props.onCollapse?.();
            expanded.update((value) => !value);
          }}
          style={{
            alignSelf: 'flex-start',
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            minHeight: isTouchIdiom() ? 44 : 28,
            paddingHorizontal: 8,
            borderRadius: radius(8),
          }}
        >
          <DisclosureChevron open={expanded()} size={14} />
          <Text style={{ ...captionTextStyle, color: C.secondary }}>{label()}</Text>
        </Button>
      </If>
    </>
  );
}
