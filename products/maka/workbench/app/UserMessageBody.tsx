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

import { computed, Text, windowSize, type JSX, type Signal } from 'nsh';
import { roomInvitation } from './RoomInviteCard';
import { tr } from './locale';
import {
  Button,
  C,
  captionTextStyle,
  controlStyle,
  DisclosureChevron,
  readingTextStyle,
} from './ui';
import {
  userMessagePreview,
  userMessagePreviewLines,
} from '../../../../plugins/shared/userMessagePreview';

export function userMessagePreviewText(
  text: string,
  options?: { maxLines?: number; availableWidth?: number },
): string | null {
  const compact = windowSize().width < 600;
  const maxLines = options?.maxLines;
  const width = options?.availableWidth;
  const columnsPerLine =
    maxLines !== undefined
      ? width && width > 60
        ? Math.max(24, Math.floor((width - 28) / 7.5))
        : compact
          ? 36
          : 68
      : undefined;
  return userMessagePreview(
    text.replace(roomInvitation, () => tr('Room invitation')),
    compact,
    maxLines !== undefined ? { maxLines, columnsPerLine } : undefined,
  );
}

export function UserMessageBody(props: {
  text(): string;
  expanded: Signal<boolean>;
  children: JSX.Element;
  menu?(body: JSX.Element): JSX.Element;
  onCollapse?(): void;
  /** Override max preview lines (e.g. 7 in Baka main chat). Ordinary chats leave unset (5). */
  maxLines?: number;
  /** Measured available width (px) inside the user bubble for width-aware wrap calculation. */
  availableWidth?(): number;
}) {
  const effectiveMaxLines = () => props.maxLines ?? userMessagePreviewLines;
  const preview = computed(() =>
    userMessagePreviewText(
      props.text(),
      props.maxLines !== undefined
        ? { maxLines: effectiveMaxLines(), availableWidth: props.availableWidth?.() }
        : undefined,
    ),
  );
  const expanded = () => props.expanded();
  const label = () => (expanded() ? tr('Collapse message') : tr('Expand message'));
  const previewBody = () => (
    <Text
      style={{
        ...readingTextStyle(),
        color: C.text,
        numberOfLines: effectiveMaxLines(),
        textOverflow: 'ellipsis',
      }}
    >
      {preview()}
    </Text>
  );

  return (
    <>
      <If when={preview() !== null && !expanded()} else={props.children}>
        {props.menu ? props.menu(previewBody()) : previewBody()}
      </If>
      <If when={preview() !== null}>
        <Button
          accessibilityLabel={label()}
          accessibilityState={{ expanded: expanded() }}
          onPress={() => {
            if (expanded()) props.onCollapse?.();
            props.expanded.update((value) => !value);
          }}
          style={{
            ...controlStyle(),
            marginLeft: -controlStyle().paddingHorizontal,
            alignSelf: 'flex-start',
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <DisclosureChevron open={expanded()} size={14} />
          <Text style={{ ...captionTextStyle, color: C.secondary }}>
            {expanded() ? tr('Show less') : tr('Show more')}
          </Text>
        </Button>
      </If>
    </>
  );
}
