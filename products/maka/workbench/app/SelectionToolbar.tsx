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

import { Overlay, Text, type Bounds } from 'nsh';
import { Presence } from 'nsh/base';
import {
  Button,
  floatingSurfaceStyle,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  overlayMotionConfig,
  PILL,
  resolveButtonRecipe,
  resolveFocusRingStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Icon, type IconName } from './Icon';
import { tr } from './locale';
import type { MessageSelection } from './messageSelection';

function ToolbarAction(props: {
  icon: IconName;
  label: string;
  selection: MessageSelection;
  onRun(passage: string, pageBounds?: Bounds): boolean | void;
}) {
  const theme = () => useResolvedTheme();
  const press = props.selection.bindPress((selected, pageBounds) => {
    const text = selected?.trim();
    if (!text) return;
    const accepted = props.onRun(selected!, pageBounds);
    if (accepted !== false) props.selection.clear();
  });
  return (
    <Button
      emphasis="quiet"
      accessibilityLabel={props.label}
      style={{
        height: 26,
        minHeight: 26,
        paddingHorizontal: 8,
        paddingVertical: 0,
        borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
        flexDirection: 'row',
        alignItems: 'center',
        gap: 5,
      }}
      focusStyle={resolveFocusRingStyle(theme())}
      {...press}
    >
      <Icon
        name={props.icon}
        size={13}
        color={resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor}
      />
      <Text
        style={{
          fontSize: FONT_SIZES.secondary,
          lineHeight: theme().terminal ? 16 : 20,
          color: theme().surfaces.floating.foregrounds.text,
          fontWeight: FONT_WEIGHTS.medium,
        }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

/** Floating action bar anchored above a settled text selection on desktop. */
export function SelectionToolbar(props: {
  selection: MessageSelection;
  onQuote?(passage: string): boolean;
  onComment?(passage: string): boolean;
  onAsk?(passage: string, anchorTop?: number): boolean | void;
}) {
  const theme = () => useResolvedTheme();
  if (theme().terminal) return null;
  const hasActions = () => !!(props.onQuote || props.onComment || props.onAsk);
  const target = () => (hasActions() ? props.selection.floating() : null);
  const anim = () => overlayMotionConfig(theme(), 'top', 'center');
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
          startingStyle={anim().startingStyle}
          style={{
            ...floatingSurfaceStyle(theme()),
            ...anim().style,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 2,
            paddingHorizontal: 4,
            paddingVertical: 3,
            borderRadius: lookRadius(theme().look, PILL),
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
          <If when={props.onComment !== undefined}>
            <ToolbarAction
              icon="squarePen"
              label={tr('Comment')}
              selection={props.selection}
              onRun={(passage) => props.onComment?.(passage) ?? false}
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
