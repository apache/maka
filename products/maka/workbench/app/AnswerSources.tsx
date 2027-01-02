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

import { cleanup, Text, View, type ViewRef } from 'nsh';
import type { AnswerSource } from './answerCitations';
import { LinkContextMenu } from './LinkContextMenu';
import {
  Button,
  FONT_SIZES,
  layeredColor,
  PILL,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveThemeNominalRadius,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';

export type { AnswerSource } from './answerCitations';
type OpenLink = (target: string, restoreFocus: () => boolean) => Promise<void>;

function SourceLink(props: { source(): AnswerSource; chip?: boolean; openLink: OpenLink }) {
  const theme = () => useResolvedTheme();
  let ref: ViewRef | undefined;
  cleanup(() => {
    ref = undefined;
  });
  const label = () =>
    props.chip ? (props.source().site ?? props.source().title) : props.source().title;
  const open = () => {
    const url = props.source().url;
    if (url)
      void props.openLink(url, () => {
        if (!ref) return false;
        ref.focus();
        return true;
      });
  };
  const chipFg = () => {
    const t = theme();
    const restBg = t.colors.raised;
    const hoverBg = layeredColor(restBg, t.colors.text, 'hover', t.dark, t.highContrast);
    const pressBg = layeredColor(restBg, t.colors.text, 'press', t.dark, t.highContrast);
    return resolveReadableToneAcross(t.colors.secondary, [restBg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const linkFg = () => {
    const t = theme();
    const panelBg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.panel.states.hover, panelBg);
    const pressBg = resolveOpaqueLayer(t.surfaces.panel.states.press, panelBg);
    return resolveReadableToneAcross(t.colors.accentText, [panelBg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  return (
    <LinkContextMenu
      style={
        props.chip
          ? { verticalAlign: 'middle', alignSelf: 'flex-start' }
          : { alignSelf: 'flex-start', maxWidth: '100%' }
      }
      url={() => props.source().url}
      onOpen={open}
      trigger={
        <Button
          ref={(node) => {
            ref = node;
          }}
          role="link"
          emphasis={props.chip ? 'bare' : 'quiet'}
          accessibilityLabel={label()}
          tooltip={<Tooltip content={props.source().url} />}
          onPress={open}
          style={
            props.chip
              ? {
                  verticalAlign: 'middle',
                  alignSelf: 'flex-start',
                  backgroundColor: theme().colors.raised,
                  borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), PILL),
                  paddingHorizontal: 6,
                  marginHorizontal: 2,
                }
              : {
                  alignSelf: 'flex-start',
                  maxWidth: '100%',
                  minHeight: 0,
                  paddingHorizontal: 0,
                  paddingVertical: 2,
                  justifyContent: 'flex-start',
                }
          }
          hoverStyle={
            props.chip
              ? {
                  backgroundColor: layeredColor(
                    theme().colors.raised,
                    theme().colors.text,
                    'hover',
                    theme().dark,
                    theme().highContrast,
                  ),
                }
              : undefined
          }
          activeStyle={
            props.chip
              ? {
                  backgroundColor: layeredColor(
                    theme().colors.raised,
                    theme().colors.text,
                    'press',
                    theme().dark,
                    theme().highContrast,
                  ),
                }
              : undefined
          }
          focusStyle={props.chip ? resolveFocusRingStyle(theme()) : undefined}
        >
          <Text
            style={
              props.chip
                ? { fontSize: FONT_SIZES.caption, lineHeight: 16, color: chipFg() }
                : {
                    fontSize: FONT_SIZES.secondary,
                    lineHeight: theme().terminal ? 16 : 20,
                    color: linkFg(),
                  }
            }
          >
            {label()}
          </Text>
        </Button>
      }
    />
  );
}

export function SourceChip(props: { source(): AnswerSource; openLink: OpenLink }) {
  const theme = () => useResolvedTheme();
  return (
    <If
      when={props.source().url}
      else={
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: theme().terminal ? 16 : 20,
            color: theme().colors.secondary,
          }}
        >
          {props.source().title}
        </Text>
      }
    >
      <SourceLink chip source={props.source} openLink={props.openLink} />
    </If>
  );
}

export function AnswerSourceList(props: {
  sources(): readonly AnswerSource[];
  openLink: OpenLink;
}) {
  const theme = () => useResolvedTheme();
  return (
    <View style={{ gap: 4 }}>
      <Each of={props.sources()} key={(source) => source.key}>
        {(source) => (
          <If
            when={source().url}
            else={
              <Text
                style={{
                  fontSize: FONT_SIZES.secondary,
                  lineHeight: theme().terminal ? 16 : 20,
                  color: theme().colors.secondary,
                }}
              >
                {source().title}
              </Text>
            }
          >
            <SourceLink source={source} openLink={props.openLink} />
          </If>
        )}
      </Each>
    </View>
  );
}
