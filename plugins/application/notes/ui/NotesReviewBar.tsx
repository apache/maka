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

import { signal, Text, View } from 'nsh';
import { DiffView } from 'nsh/base';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from '../../../../products/maka/workbench/app/ui';
import type { NoteDiffHunk } from './noteDiff';

export interface NotesReviewBarProps {
  readonly hunks: () => readonly NoteDiffHunk[];
  readonly activeIndex: () => number;
  readonly busy?: () => boolean;
  readonly onSelectIndex: (next: number) => void;
  readonly onAcceptHunk: (hunk: NoteDiffHunk) => void;
  readonly onRejectHunk: (hunk: NoteDiffHunk) => void;
  readonly onAcceptAll: () => void;
  readonly onRejectAll: () => void;
}

export function NotesReviewBar(props: NotesReviewBarProps) {
  const expanded = signal(true);
  const activeHunk = () => {
    const list = props.hunks();
    if (list.length === 0) return null;
    const idx = Math.max(0, Math.min(props.activeIndex(), list.length - 1));
    return list[idx] ?? null;
  };
  const totals = () => {
    let added = 0;
    let removed = 0;
    for (const h of props.hunks()) {
      added += h.afterLines.length;
      removed += h.beforeLines.length;
    }
    return { added, removed };
  };

  return (
    <View
      style={{
        backgroundColor: C.card,
        borderBottomWidth: lineWidth(),
        borderBottomColor: C.lineSoft,
      }}
    >
      <View
        style={{
          paddingHorizontal: 12,
          paddingVertical: 6,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          flexWrap: 'wrap',
        }}
      >
        <Icon name="ask" size={14} color={C.accentText} />
        <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
          {`${tr('Review')} · ${Math.min(props.activeIndex() + 1, props.hunks().length)}/${props.hunks().length} (+${totals().added} / -${totals().removed})`}
        </Text>

        <If when={props.hunks().length > 1}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
            <Button
              accessibilityLabel={tr('Previous match')}
              onPress={() => {
                const len = props.hunks().length;
                if (len > 0) props.onSelectIndex((props.activeIndex() - 1 + len) % len);
              }}
              style={{
                width: 22,
                height: 22,
                borderRadius: radius(5),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="up" size={12} color={C.secondary} />
            </Button>
            <Button
              accessibilityLabel={tr('Next match')}
              onPress={() => {
                const len = props.hunks().length;
                if (len > 0) props.onSelectIndex((props.activeIndex() + 1) % len);
              }}
              style={{
                width: 22,
                height: 22,
                borderRadius: radius(5),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="down" size={12} color={C.secondary} />
            </Button>
          </View>
        </If>

        <View style={{ flex: 1 }} />

        <Button
          accessibilityLabel={tr('Review')}
          onPress={() => expanded.set(!expanded())}
          style={{
            height: 24,
            paddingHorizontal: 6,
            borderRadius: radius(6),
            backgroundColor: expanded() ? stateLayer('selected') : 'transparent',
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name={expanded() ? 'up' : 'down'} size={12} color={C.secondary} />
        </Button>

        <If when={activeHunk() !== null}>
          <Button
            accessibilityLabel={tr('Accept')}
            disabled={props.busy?.() ?? false}
            onPress={() => {
              const h = activeHunk();
              if (h && !(props.busy?.() ?? false)) props.onAcceptHunk(h);
            }}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(6),
              backgroundColor: C.accent,
              justifyContent: 'center',
            }}
          >
            <Text
              style={{ ...captionTextStyle, color: C.onAccent, fontWeight: fontWeights.medium }}
            >
              {tr('Accept')}
            </Text>
          </Button>
          <Button
            accessibilityLabel={tr('Undo')}
            disabled={props.busy?.() ?? false}
            onPress={() => {
              const h = activeHunk();
              if (h && !(props.busy?.() ?? false)) props.onRejectHunk(h);
            }}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(6),
              backgroundColor: C.raised,
              justifyContent: 'center',
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Undo')}</Text>
          </Button>
        </If>

        <If when={props.hunks().length > 1}>
          <Button
            accessibilityLabel={tr('Discard')}
            disabled={props.busy?.() ?? false}
            onPress={() => {
              if (!(props.busy?.() ?? false)) props.onRejectAll();
            }}
            style={{
              height: 24,
              paddingHorizontal: 8,
              borderRadius: radius(6),
              justifyContent: 'center',
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.danger }}>{tr('Discard')}</Text>
          </Button>
        </If>

        <Button
          accessibilityLabel={tr('Close')}
          onPress={props.onAcceptAll}
          style={{
            width: 22,
            height: 22,
            borderRadius: radius(5),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" size={12} color={C.muted} />
        </Button>
      </View>

      <If when={expanded() && activeHunk() !== null}>
        <View style={{ paddingHorizontal: 12, paddingBottom: 8 }}>
          <DiffView
            language="note.md"
            oldValue={activeHunk()!.beforeLines.join('\n')}
            newValue={activeHunk()!.afterLines.join('\n')}
            layout="unified"
            indicators="classic"
            lineNumbers={false}
            fontSize={codeTextStyle.fontSize}
            lineHeight={codeTextStyle.lineHeight}
            softWrap
            style={{
              height: Math.min(
                180,
                Math.max(
                  48,
                  (activeHunk()!.beforeLines.length + activeHunk()!.afterLines.length + 1) *
                    codeTextStyle.lineHeight,
                ),
              ),
              borderRadius: radius(6),
              overflow: 'hidden',
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
            }}
          />
        </View>
      </If>
    </View>
  );
}
