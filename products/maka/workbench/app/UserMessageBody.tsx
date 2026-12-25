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
import {
  searchMatchBackground,
  splitHighlightRuns,
  type PreviewSearchHighlighter,
} from './conversationFindCore';
import { roomInvitation } from './RoomInviteCard';
import { tr } from './locale';
import {
  Button,
  C,
  captionTextStyle,
  controlStyle,
  DisclosureChevron,
  isDark,
  readingTextStyle,
} from './ui';
import {
  userMessagePreview,
  userMessagePreviewLines,
} from '../../../../plugins/shared/userMessagePreview';

export function UserMessageBody(props: {
  text(): string;
  expanded: Signal<boolean>;
  children: JSX.Element;
  menu?(body: JSX.Element): JSX.Element;
  onCollapse?(): void;
  highlightPreview?: PreviewSearchHighlighter;
}) {
  const preview = computed(() =>
    userMessagePreview(
      props.text().replace(roomInvitation, () => tr('Room invitation')),
      windowSize().width < 600,
    ),
  );
  const expanded = () => props.expanded();
  const label = () => (expanded() ? tr('Collapse message') : tr('Expand message'));
  const previewRuns = () => {
    const text = preview();
    if (!text) return null;
    const active = props.highlightPreview?.(text);
    if (!active || active.ranges.length === 0) return null;
    return splitHighlightRuns(text, active.ranges, active.current);
  };
  const previewBody = () => (
    <Text
      style={{
        ...readingTextStyle(),
        color: C.text,
        numberOfLines: userMessagePreviewLines,
        textOverflow: 'ellipsis',
      }}
    >
      <If when={previewRuns() !== null} else={preview()}>
        <Each of={previewRuns() ?? []} key={(run) => `${run.offset}:${run.text.length}`}>
          {(run) => (
            <Text
              style={
                run().kind === 'plain'
                  ? undefined
                  : {
                      backgroundColor: searchMatchBackground(isDark(), run().kind === 'current'),
                    }
              }
            >
              {run().text}
            </Text>
          )}
        </Each>
      </If>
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
