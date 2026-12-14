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
import {
  C,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from '../../../../products/maka/workbench/app/ui';

export const NOTES_EDITOR_CLASSES: RichEditorClasses = {
  taskCheckbox:
    'size-4 mr-2 mt-1 rounded border border-border cursor-pointer transition duration-150 ease-out hover:border-foreground/40 hover:bg-foreground/5 active:scale-90 checked:bg-primary checked:border-primary checked:hover:bg-primary/80',
  taskCheckmark: 'text-primary-foreground',
};

export function buildNotesEditorStyles(fullscreen: boolean): RichEditorStyles {
  return {
    root: {
      color: C.text,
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
      color: C.muted,
    },
    bulletMarker: {
      color: C.muted,
    },
    orderedMarker: {
      color: C.muted,
    },
    selectedNode: {
      borderRadius: radius(8),
      borderWidth: lineWidth(),
      borderColor: C.accent,
    },
    selectedCell: {
      backgroundColor: stateLayer('selected'),
    },
    tableGrip: {
      backgroundColor: C.line,
    },
    tableResizeHandle: {
      backgroundColor: C.accent,
    },
    tableDropIndicator: {
      backgroundColor: C.accent,
    },
    nodes: {
      paragraph: {
        fontSize: 15,
        lineHeight: 26,
        color: C.text,
        marginBottom: 10,
      },
      'heading[level=1]': {
        fontSize: 28,
        lineHeight: 36,
        fontWeight: fontWeights.bold,
        letterSpacing: -0.5,
        color: C.text,
        marginTop: 24,
        marginBottom: 12,
        paddingBottom: 6,
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
      },
      'heading[level=2]': {
        fontSize: 22,
        lineHeight: 30,
        fontWeight: fontWeights.semibold,
        letterSpacing: -0.35,
        color: C.text,
        marginTop: 22,
        marginBottom: 10,
        paddingBottom: 4,
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
      },
      'heading[level=3]': {
        fontSize: 18,
        lineHeight: 26,
        fontWeight: fontWeights.semibold,
        letterSpacing: -0.2,
        color: C.text,
        marginTop: 18,
        marginBottom: 8,
      },
      'heading[level=4]': {
        fontSize: 16,
        lineHeight: 24,
        fontWeight: fontWeights.semibold,
        color: C.text,
        marginTop: 14,
        marginBottom: 6,
      },
      'heading[level=5]': {
        fontSize: 14,
        lineHeight: 22,
        fontWeight: fontWeights.semibold,
        color: C.secondary,
        marginTop: 12,
        marginBottom: 4,
      },
      'heading[level=6]': {
        fontSize: 13,
        lineHeight: 20,
        fontWeight: fontWeights.semibold,
        letterSpacing: 0.3,
        color: C.muted,
        marginTop: 10,
        marginBottom: 4,
      },
      blockquote: {
        borderLeftWidth: 3,
        borderLeftColor: C.accent,
        paddingLeft: 14,
        paddingVertical: 4,
        marginTop: 8,
        marginBottom: 12,
        color: C.secondary,
        fontStyle: 'italic',
      },
      codeBlock: {
        fontFamily: 'monospace',
        fontSize: 13,
        lineHeight: 20,
        backgroundColor: C.card,
        borderWidth: lineWidth(),
        borderColor: C.lineSoft,
        borderRadius: radius(8),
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
        backgroundColor: C.line,
        marginVertical: 18,
      },
      table: {
        marginVertical: 12,
        borderWidth: lineWidth(),
        borderColor: C.line,
        borderRadius: radius(6),
      },
      tableHeader: {
        fontWeight: fontWeights.semibold,
        backgroundColor: C.card,
        paddingHorizontal: 10,
        paddingVertical: 7,
        borderWidth: lineWidth(),
        borderColor: C.lineSoft,
      },
      tableCell: {
        paddingHorizontal: 10,
        paddingVertical: 7,
        borderWidth: lineWidth(),
        borderColor: C.lineSoft,
      },
    },
    marks: {
      bold: {
        fontWeight: fontWeights.bold,
      },
      italic: {
        fontStyle: 'italic',
      },
      underline: {
        textDecorationLine: 'underline',
      },
      strike: {
        textDecorationLine: 'line-through',
        color: C.muted,
      },
      code: {
        fontFamily: 'monospace',
        fontSize: 13,
        backgroundColor: C.card,
        borderRadius: radius(4),
        paddingHorizontal: 4,
        color: C.accentText,
      },
      link: {
        color: C.accentText,
        textDecorationLine: 'underline',
      },
      highlight: {
        backgroundColor: stateLayer('selected'),
        borderRadius: radius(3),
        paddingHorizontal: 2,
      },
    },
  };
}
