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

import { computed, Text, token, windowSize, type JSX } from 'nsh';
import {
  userMessagePreview,
  userMessagePreviewLines,
} from '../../../../../../plugins/shared/userMessagePreview';
import { tr } from '../../locale';
import { hapticSelection } from '../../state/preferences';
import { type } from '../../theme/tokens';
import { Button, Icon } from '../../ui';

export function UserMessageBody(props: {
  text(): string;
  expanded: boolean;
  onToggle(): void;
  children?: JSX.Element;
}) {
  const preview = computed(() => userMessagePreview(props.text(), windowSize().width < 600));
  const expanded = () => props.expanded;
  const label = () => (expanded() ? tr('Collapse message') : tr('Expand message'));

  return (
    <>
      <If
        when={preview() !== null && !expanded()}
        else={
          props.children ?? (
            <Text style={{ ...type.body, color: token('foreground') }}>{props.text()}</Text>
          )
        }
      >
        <Text
          style={{
            ...type.body,
            color: token('foreground'),
            numberOfLines: userMessagePreviewLines,
            textOverflow: 'ellipsis',
          }}
        >
          {preview()}
        </Text>
      </If>
      <If when={preview() !== null}>
        <Button
          accessibilityLabel={label()}
          accessibilityState={{ expanded: expanded() }}
          onPress={() => {
            hapticSelection();
            props.onToggle();
          }}
          style={{
            alignSelf: 'flex-start',
            flexDirection: 'row',
            alignItems: 'center',
            minHeight: 44,
            gap: 6,
            paddingHorizontal: 8,
            marginLeft: -8,
            borderRadius: 8,
          }}
        >
          <Icon
            name={expanded() ? 'chevronDown' : 'chevronRight'}
            size={13}
            color={token('tertiary-foreground')}
          />
          <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
            {expanded() ? tr('Show less') : tr('Show more')}
          </Text>
        </Button>
      </If>
    </>
  );
}
