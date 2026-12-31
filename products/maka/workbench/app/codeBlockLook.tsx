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

import { Text } from 'nsh';
import { tr } from './locale';
import { FONT_SIZES, lookRadius, useResolvedTheme } from '@maka-agent/ui';

/** One look for every code block: in a reply, and a diagram's source. */
export const codeBlockActions = () => [
  { id: 'wrap', label: tr('Wrap code') },
  { id: 'copy', label: tr('Copy code block') },
];

export function CodeBlockAction(props: { action: { id: string; label?: string | null } }) {
  const theme = () => useResolvedTheme();
  return (
    <Text
      style={[
        {
          fontSize: FONT_SIZES.secondary,
          lineHeight: theme().terminal ? 16 : 20,
          color: theme().surfaces.panel.foregrounds.muted,
        },
        { userSelect: 'none' },
      ]}
    >
      {props.action.id === 'wrap' ? tr('Wrap code') : (props.action.label ?? props.action.id)}
    </Text>
  );
}

/** `corner` is the block's radius in the default look. */
export function codeBlockStyles(color: string, corner: number) {
  const theme = useResolvedTheme();
  const secondaryText = {
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme.terminal ? 16 : 20,
  };
  return {
    codeBlock: {
      backgroundColor: theme.surfaces.group.background,
      borderColor: theme.colors.lineSoft,
      borderRadius: theme.terminal ? 0 : lookRadius(theme.look, corner),
      borderWidth: theme.geometry.lineWidth,
    },
    codeBlockCode: {
      fontFamily: 'monospace' as const,
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme.terminal ? 16 : 20,
      color,
    },
    codeBlockHeader: theme.terminal
      ? { color: theme.surfaces.group.foregrounds.muted }
      : { color: theme.surfaces.group.foregrounds.muted, paddingHorizontal: 12, paddingTop: 8 },
    // The desktop starts the language where the code starts.
    codeBlockLanguage: theme.terminal ? secondaryText : { ...secondaryText, paddingLeft: 4 },
  };
}
