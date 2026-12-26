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

import { Overlay, platform, Text, type Bounds } from 'nsh';
import { Presence } from 'nsh/base';
import { Icon, type IconName } from './Icon';
import { tr } from './locale';
import type { AnnotationAction, MessageSelection, SelectionLocation } from './messageSelection';
import {
  Button,
  C,
  captionTextStyle,
  floatingStyle,
  overlayMotionProps,
  PILL,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  fontWeights,
} from './ui';

function ToolbarAction(props: {
  icon: IconName;
  label: string;
  selection: MessageSelection;
  onRun(passage: string, pageBounds?: Bounds, location?: SelectionLocation): boolean | void;
}) {
  const press = props.selection.bindPress((selected, pageBounds, location) => {
    const text = selected?.trim();
    if (!text) return;
    const accepted = props.onRun(selected!, pageBounds, location);
    if (accepted !== false) props.selection.clear();
  });
  return (
    <Button
      accessibilityLabel={props.label}
      style={{
        height: 26,
        paddingHorizontal: 8,
        borderRadius: radius(PILL),
        flexDirection: 'row',
        alignItems: 'center',
        gap: 5,
      }}
      focusStyle={quietFocusStyle()}
      {...press}
    >
      <Icon name={props.icon} size={13} color={C.secondary} />
      <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
        {props.label}
      </Text>
    </Button>
  );
}

/** Floating action bar anchored above a settled text selection on desktop. */
export function SelectionToolbar(props: {
  selection: MessageSelection;
  onQuote?(passage: string): boolean;
  allowHighlight?: boolean;
  onAnnotate?(
    passage: string,
    location: SelectionLocation | undefined,
    action: AnnotationAction,
  ): boolean;
  onAsk?(passage: string, anchorTop?: number): boolean | void;
}) {
  if (platform.idiom === 'terminal') return null;
  const hasActions = () => !!(props.onQuote || props.onAnnotate || props.onAsk);
  const target = () => (hasActions() ? props.selection.floating() : null);
  const anim = () => overlayMotionProps('top', 'center');
  return (
    <If when={target() !== null}>
      <Overlay
        anchor={target()!.pageBounds}
        placement="top"
        align="center"
        offset={8}
        margin={8}
        onCancel={() => props.selection.clear()}
        style={{ backgroundColor: 'transparent', pointerEvents: 'box-none' }}
      >
        <Presence
          when
          class={anim().class}
          startingClass={anim().startingClass}
          style={{
            ...floatingStyle(),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 2,
            paddingHorizontal: 4,
            paddingVertical: 3,
            borderRadius: radius(PILL),
          }}
        >
          <If when={props.onQuote !== undefined}>
            <ToolbarAction
              icon="snippet"
              label={tr('Quote')}
              selection={props.selection}
              onRun={(passage) => props.onQuote?.(passage) ?? false}
            />
          </If>
          <If when={props.allowHighlight && props.onAnnotate !== undefined}>
            <ToolbarAction
              icon="marker"
              label={tr('Highlight')}
              selection={props.selection}
              onRun={(passage, _, location) =>
                props.onAnnotate?.(passage, location, 'highlight') ?? false
              }
            />
          </If>
          <If when={props.onAnnotate !== undefined}>
            <ToolbarAction
              icon="squarePen"
              label={tr('Comment')}
              selection={props.selection}
              onRun={(passage, _, location) =>
                props.onAnnotate?.(passage, location, 'comment') ?? false
              }
            />
          </If>
          <If when={props.onAsk !== undefined}>
            <ToolbarAction
              icon="ask"
              label={tr('Ask beside')}
              selection={props.selection}
              onRun={(passage, pageBounds) => props.onAsk?.(passage, pageBounds?.origin.y)}
            />
          </If>
        </Presence>
      </Overlay>
    </If>
  );
}
