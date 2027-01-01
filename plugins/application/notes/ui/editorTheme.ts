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

import type { RichEditorClasses, RichEditorStyles } from 'nsh/base';
import { FONT_WEIGHTS, lookRadius, useResolvedTheme } from '@maka-agent/ui';

export const NOTES_EDITOR_CLASSES: RichEditorClasses = {
  taskCheckbox:
    'size-4 mr-2 mt-1 rounded border border-border cursor-pointer transition duration-150 ease-out hover:border-foreground/40 hover:bg-foreground/5 active:scale-90 checked:bg-primary checked:border-primary checked:hover:bg-primary/80',
  taskCheckmark: 'text-primary-foreground',
};

export function buildNotesEditorStyles(fullscreen: boolean): RichEditorStyles {
  const theme = useResolvedTheme();
  const r = (n: number) => (theme.terminal ? 0 : lookRadius(theme.look, n));
  const lw = theme.geometry.lineWidth;
  const fg = theme.surfaces.panel.foregrounds;
  return {
    root: {
      color: fg.text,
      fontSize: 15,
      lineHeight: 26,
    },
    content: {
      maxWidth: 780,
      width: '100%',
      alignSelf: 'center',
      paddingHorizontal: fullscreen ? 48 : 24,
      paddingTop: 22,
      paddingBottom: 180,
    },
    placeholder: {
      color: fg.muted,
    },
    bulletMarker: {
      color: fg.muted,
    },
    orderedMarker: {
      color: fg.muted,
    },
    selectedNode: {
      borderRadius: r(8),
      borderWidth: lw,
      borderColor: theme.colors.accent,
    },
    // Translucent state overlay so cell text remains legible under selection tint.
    selectedCell: {
      backgroundColor: theme.states.selected,
    },
    tableGrip: {
      backgroundColor: theme.colors.line,
    },
    tableResizeHandle: {
      backgroundColor: theme.colors.accent,
    },
    tableDropIndicator: {
      backgroundColor: theme.colors.accent,
    },
    nodes: {
      paragraph: {
        fontSize: 15,
        lineHeight: 26,
        color: fg.text,
        marginBottom: 10,
      },
      'heading[level=1]': {
        fontSize: 28,
        lineHeight: 36,
        fontWeight: FONT_WEIGHTS.bold,
        letterSpacing: -0.5,
        color: fg.text,
        marginTop: 24,
        marginBottom: 12,
        paddingBottom: 6,
        borderBottomWidth: lw,
        borderBottomColor: theme.colors.lineSoft,
      },
      'heading[level=2]': {
        fontSize: 22,
        lineHeight: 30,
        fontWeight: FONT_WEIGHTS.semibold,
        letterSpacing: -0.35,
        color: fg.text,
        marginTop: 22,
        marginBottom: 10,
        paddingBottom: 4,
        borderBottomWidth: lw,
        borderBottomColor: theme.colors.lineSoft,
      },
      'heading[level=3]': {
        fontSize: 18,
        lineHeight: 26,
        fontWeight: FONT_WEIGHTS.semibold,
        letterSpacing: -0.2,
        color: fg.text,
        marginTop: 18,
        marginBottom: 8,
      },
      'heading[level=4]': {
        fontSize: 16,
        lineHeight: 24,
        fontWeight: FONT_WEIGHTS.semibold,
        color: fg.text,
        marginTop: 14,
        marginBottom: 6,
      },
      'heading[level=5]': {
        fontSize: 14,
        lineHeight: 22,
        fontWeight: FONT_WEIGHTS.semibold,
        color: fg.secondary,
        marginTop: 12,
        marginBottom: 4,
      },
      'heading[level=6]': {
        fontSize: 13,
        lineHeight: 20,
        fontWeight: FONT_WEIGHTS.semibold,
        letterSpacing: 0.3,
        color: fg.muted,
        marginTop: 10,
        marginBottom: 4,
      },
      blockquote: {
        borderLeftWidth: 3,
        borderLeftColor: theme.colors.accent,
        paddingLeft: 14,
        paddingVertical: 4,
        marginTop: 8,
        marginBottom: 12,
        color: fg.secondary,
        fontStyle: 'italic',
      },
      codeBlock: {
        fontFamily: 'monospace',
        fontSize: 13,
        lineHeight: 20,
        backgroundColor: theme.surfaces.group.background,
        borderWidth: lw,
        borderColor: theme.colors.lineSoft,
        borderRadius: r(8),
        paddingHorizontal: 14,
        paddingVertical: 12,
        marginTop: 8,
        marginBottom: 12,
      },
      bulletList: {
        paddingLeft: 24,
        marginBottom: 10,
        gap: 4,
      },
      orderedList: {
        paddingLeft: 24,
        marginBottom: 10,
        gap: 4,
      },
      taskList: {
        paddingLeft: 4,
        marginBottom: 10,
        gap: 4,
      },
      listItem: {
        marginBottom: 2,
      },
      taskItem: {
        marginBottom: 2,
      },
      horizontalRule: {
        height: 1,
        backgroundColor: theme.colors.line,
        marginVertical: 18,
      },
      table: {
        marginVertical: 12,
        borderWidth: lw,
        borderColor: theme.colors.line,
        borderRadius: r(6),
      },
      tableHeader: {
        fontWeight: FONT_WEIGHTS.semibold,
        backgroundColor: theme.surfaces.group.background,
        paddingHorizontal: 10,
        paddingVertical: 7,
        borderWidth: lw,
        borderColor: theme.colors.lineSoft,
      },
      tableCell: {
        paddingHorizontal: 10,
        paddingVertical: 7,
        borderWidth: lw,
        borderColor: theme.colors.lineSoft,
      },
    },
    marks: {
      bold: {
        fontWeight: FONT_WEIGHTS.bold,
      },
      italic: {
        fontStyle: 'italic',
      },
      underline: {
        textDecorationLine: 'underline',
      },
      strike: {
        textDecorationLine: 'line-through',
        color: fg.muted,
      },
      code: {
        fontFamily: 'monospace',
        fontSize: 13,
        backgroundColor: theme.surfaces.group.background,
        borderRadius: r(4),
        paddingHorizontal: 4,
        color: theme.surfaces.group.foregrounds.accentText,
      },
      link: {
        color: fg.accentText,
        textDecorationLine: 'underline',
      },
      highlight: {
        backgroundColor: theme.states.selected,
        borderRadius: r(3),
        paddingHorizontal: 2,
      },
    },
  };
}
