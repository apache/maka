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

import { Scroll, View, type JSX, type ScrollRef } from 'nsh';
import type { FloatingSessionInput } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { floatingTargetKey, glassInset, type Layout } from './FloatingOverlayController';
import { RelayBar } from './RelayBar';
import type { Editor } from './voiceRelay';

export function BakaFloatingPanel(props: {
  sessionId: string;
  target(): FloatingSessionInput['target'] | null;
  open: FloatingSessionInput['open'];
  engage: FloatingSessionInput['engage'];
  editNote(initial: string, targetKey?: string): Promise<string | null>;
  editor: Editor | null;
  edit(kind?: 'quick' | 'call'): void;
  release(note?: string | null): void;
  layout: Layout;
  conversation(input: FloatingSessionInput): JSX.Element;
  engaged: boolean;
  measure(height: number): void;
}) {
  return (
    <View
      style={{
        width: props.layout.panel.width - 2 * glassInset,
        maxHeight: props.layout.panel.height,
        paddingBottom: glassInset,
      }}
      onLayout={({ bounds }) => props.measure(bounds.size.height)}
    >
      <Each of={props.target() ? [props.target()!] : []} key={floatingTargetKey}>
        {(item) => {
          const target = item();
          const targetKey = floatingTargetKey(target);
          const input: FloatingSessionInput = {
            chrome: 'floating',
            target,
            open: props.open,
            engage: props.engage,
            editNote: (initial) => props.editNote(initial, targetKey),
          };
          let scroll: ScrollRef | undefined;
          let follow = target.kind === 'session';
          let height = 0;
          const tail = () => {
            if (follow) scroll?.scrollTo({ y: height, animated: false });
          };
          return (
            <Scroll
              ref={(node) => {
                scroll = node;
              }}
              onLayout={tail}
              onScroll={({ contentSize, size, offset }) => {
                follow =
                  target.kind === 'session' && offset.y + size.height >= contentSize.height - 1;
              }}
              scrollable={props.engaged}
              style={{ flexShrink: 1 }}
            >
              <View
                onLayout={({ bounds }) => {
                  height = bounds.size.height;
                  tail();
                }}
              >
                {props.conversation(input)}
              </View>
            </Scroll>
          );
        }}
      </Each>
      <RelayBar
        sessionId={props.sessionId}
        open={props.open}
        editor={props.editor}
        edit={props.edit}
        release={props.release}
      />
    </View>
  );
}
