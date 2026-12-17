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

import type { TerminalMouseInput } from 'maka/host';
import type {
  RawAction,
  TerminalModifiers,
  TerminalSize,
} from '../../../../packages/plugin-sdk/src/index.js';

export function mouseAction(input: TerminalMouseInput): RawAction {
  const held = input.modifiers;
  const modifiers = (['ctrl', 'alt', 'shift'] as const).filter((m) =>
    m === 'ctrl' ? held.control : held[m],
  ) as TerminalModifiers;
  const { action, button, col: x, row: y } = input;
  if (action === 'wheelUp' || action === 'wheelDown')
    return {
      type: 'mouse',
      event: 'scroll',
      x,
      y,
      direction: action === 'wheelUp' ? 'up' : 'down',
      modifiers,
    };
  return { type: 'mouse', event: action, x, y, ...(button ? { button } : {}), modifiers };
}

type Item =
  | { size: TerminalSize }
  | { data: string; bytes: number }
  | { action: RawAction; bytes: number };
export type ControlBatch =
  | { size: TerminalSize; input?: string; actions?: RawAction[] }
  | { input: string }
  | { actions: RawAction[] };
const encoder = new TextEncoder();
const block = 8192;
const budget = 32 * 1024;

export function controlQueue() {
  const items: Item[] = [];
  let head = 0;
  let waiting = 0;
  let lastSize: TerminalSize | undefined;
  const last = () => (head < items.length ? items[items.length - 1] : undefined);
  const pushAction = (action: RawAction, bytes: number) => {
    const tail = last();
    if (tail && 'action' in tail) {
      const prev = tail.action;
      if (
        action.type === 'mouse' &&
        action.event === 'move' &&
        prev.type === 'mouse' &&
        prev.event === 'move' &&
        prev.button === action.button &&
        prev.modifiers?.length === action.modifiers?.length &&
        prev.modifiers?.[0] === action.modifiers?.[0] &&
        prev.modifiers?.[1] === action.modifiers?.[1] &&
        prev.modifiers?.[2] === action.modifiers?.[2]
      ) {
        tail.action = action;
        return true;
      }
      if (
        action.type === 'text' &&
        prev.type === 'text' &&
        prev.text.length + action.text.length <= block
      ) {
        prev.text += action.text;
        tail.bytes += bytes;
        waiting += bytes;
        return waiting <= 1024 * 1024;
      }
    }
    items.push({ action, bytes });
    waiting += bytes;
    return items.length - head <= 1024 && waiting <= 1024 * 1024;
  };
  const pushData = (data: string, bytes: number) => {
    const tail = last();
    if (tail && 'data' in tail && tail.bytes + bytes <= budget) {
      tail.data += data;
      tail.bytes += bytes;
      waiting += bytes;
      return waiting <= 1024 * 1024;
    }
    items.push({ data, bytes });
    waiting += bytes;
    return items.length - head <= 1024 && waiting <= 1024 * 1024;
  };
  return {
    confirmSize(size: TerminalSize) {
      const first = items[head];
      if (
        first &&
        'size' in first &&
        first.size.cols === size.cols &&
        first.size.rows === size.rows
      )
        head++;
    },
    resize(size: TerminalSize) {
      if (size.cols === lastSize?.cols && size.rows === lastSize.rows) return true;
      lastSize = size;
      const tail = last();
      if (tail && 'size' in tail) tail.size = size;
      else items.push({ size });
      return items.length - head <= 1024;
    },
    addData(text: string) {
      if (!text) return true;
      for (let start = 0; start < text.length; ) {
        let end = Math.min(text.length, start + block);
        if (
          end < text.length &&
          ((text.charCodeAt(end - 1) >= 0xd800 && text.charCodeAt(end - 1) <= 0xdbff) ||
            (text[end - 1] === '\r' && text[end] === '\n'))
        )
          end--;
        const piece = text.slice(start, end);
        const bytes =
          piece.length === 1 && piece.charCodeAt(0) < 128 ? 1 : encoder.encode(piece).length;
        if (!pushData(piece, bytes)) return false;
        start = end;
      }
      return true;
    },
    addAction(action: RawAction) {
      if (!('text' in action)) return pushAction(action, 32);
      const text = action.text;
      for (let start = 0; start < text.length; ) {
        let end = Math.min(text.length, start + block);
        if (
          end < text.length &&
          ((text.charCodeAt(end - 1) >= 0xd800 && text.charCodeAt(end - 1) <= 0xdbff) ||
            (text[end - 1] === '\r' && text[end] === '\n'))
        )
          end--;
        const piece = text.slice(start, end);
        const utf8 =
          piece.length === 1 && piece.charCodeAt(0) < 128 ? 1 : encoder.encode(piece).length;
        const bytes = utf8 + (action.type === 'paste' ? 12 : 0);
        if (!pushAction({ type: action.type, text: piece }, bytes)) return false;
        start = end;
      }
      return true;
    },
    take(): ControlBatch | null {
      const first = items[head];
      if (!first) return null;
      const size = 'size' in first ? first.size : undefined;
      if (size) head++;
      const next = items[head];
      let bytes = 0;
      let batch: ControlBatch | null = size ? { size } : null;
      if (next && 'data' in next) {
        let input = '';
        while (head < items.length) {
          const item = items[head]!;
          if (!('data' in item) || (bytes > 0 && bytes + item.bytes > budget)) break;
          input += item.data;
          bytes += item.bytes;
          head++;
        }
        batch = size ? { size, input } : { input };
      } else if (next && 'action' in next) {
        const actions: RawAction[] = [];
        while (head < items.length && actions.length < 64) {
          const item = items[head]!;
          if (!('action' in item) || (bytes > 0 && bytes + item.bytes > budget)) break;
          actions.push(item.action);
          bytes += item.bytes;
          head++;
        }
        batch = size ? { size, actions } : { actions };
      }
      waiting -= bytes;
      if (head === items.length || head >= 128) {
        items.splice(0, head);
        head = 0;
      }
      return batch;
    },
  };
}
