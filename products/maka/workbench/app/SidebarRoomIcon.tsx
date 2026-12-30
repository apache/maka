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

import { Canvas, Path2D, platform, reduceMotion, Text, View } from 'nsh';
import { SIDEBAR_MARK_SLOT, SIDEBAR_SPIN_MS, SidebarStatusMark } from './SidebarStatusMark';
import { C } from './ui';

const shapes = {
  line: 'M2 12l4-4 3 2 5-6M10.5 4H14v3.5',
  car: 'M2.5 11V8.5l1.6-4h7.8l1.6 4V11zM2.5 8.5h11M4.5 11v1.5M11.5 11v1.5',
  chip: 'M4.5 4.5h7v7h-7zM6.5 2v2.5M9.5 2v2.5M6.5 11.5V14M9.5 11.5V14M2 6.5h2.5M2 9.5h2.5M11.5 6.5H14M11.5 9.5H14',
  cards:
    'M8 2.2C6 5 3 6.3 3 8.9c0 2.3 3 2.9 4.3 1.1L6.3 13.5h3.4L8.7 10c1.3 1.8 4.3 1.2 4.3-1.1C13 6.3 10 5 8 2.2z',
  hash: 'M6 2.5L4.8 13.5M11.2 2.5L10 13.5M3 6h10.5M2.5 10H13',
  eye: 'M1.8 8S4 4 8 4s6.2 4 6.2 4S12 12 8 12 1.8 8 1.8 8zM8 6.3a1.7 1.7 0 1 0 0 3.4a1.7 1.7 0 0 0 0-3.4',
  book: 'M8 4C6.5 3 4.5 3 2.5 3.3v9C4.5 12 6.5 12 8 13c1.5-1 3.5-1 5.5-.7v-9C11.5 3 9.5 3 8 4zM8 4v9',
  bulb: 'M6 11.5h4M6.5 13.5h3M8 2.5a4 4 0 0 0-2.3 7.3c.5.4.5 1 .5 1.7h3.6c0-.7 0-1.3.5-1.7A4 4 0 0 0 8 2.5z',
  pen: 'M3 13l.7-3L10.5 3.2l2.3 2.3L6 12.3zM9 4.7L11.3 7',
  talk: 'M3 3.5h10v7H7.5L4.5 13v-2.5H3z',
} as const;

type Shape = keyof typeof shapes;

// The first match wins. A title that matches nothing keeps the speech bubble.
const subjects: readonly (readonly [Shape, RegExp])[] = [
  ['hash', /slack|discord|频道|頻道|\bchannel/i],
  ['cards', /棋|牌|游戏|遊戲|\b(game|chess|poker)/i],
  ['car', /汽车|汽車|电动车|電動車|充电|充電|\b(cars?|auto|vehicle|ev)\b/i],
  ['chip', /芯片|晶片|半导体|半導體|算力|\b(chips?|gpu|cpu|semiconductor|hardware)\b/i],
  [
    'line',
    /股|基金|行情|数据|數據|指数|指數|纳斯达克|納斯達克|宏观|宏觀|\b(stocks?|markets?|nasdaq|finance|metrics|data|analytics)\b/i,
  ],
  ['eye', /观察|觀察|检查|檢查|监控|監控|巡检|巡檢|\b(watch|monitor|review|check)/i],
  [
    'book',
    /读书|讀書|论文|論文|学习|學習|文档|文檔|文件|\b(read|books?|papers?|docs?|study|learn)/i,
  ],
  ['bulb', /点子|點子|创意|創意|灵感|靈感|计划|計畫|\b(ideas?|brainstorm|plans?|planning)\b/i],
  ['pen', /思考|随手|隨手|写作|寫作|设计|設計|日记|日記|\b(writ|design|journal|notes?\b|draft)/i],
];

const paths = new Map<Shape, Path2D>();
function shapePath(shape: Shape): Path2D {
  let cached = paths.get(shape);
  if (!cached) {
    cached = new Path2D(shapes[shape]);
    paths.set(shape, cached);
  }
  return cached;
}

/** What a Room is about, drawn from its title: grey when read, accent when something is new. */
export function SidebarRoomIcon(props: {
  title(): string;
  unread(): boolean;
  kind(): 'working' | 'blocked' | null;
}) {
  const shape = () => subjects.find(([, words]) => words.test(props.title()))?.[0] ?? 'talk';
  const color = () => (props.unread() ? C.accentText : C.secondary);
  if (platform.idiom === 'terminal')
    return (
      <Text
        accessibilityElementsHidden
        style={{ color: props.kind() === 'blocked' ? C.warning : color() }}
      >
        {props.kind() === 'blocked' ? '?' : '#'}
      </Text>
    );
  return (
    <View
      style={{ width: SIDEBAR_MARK_SLOT, height: SIDEBAR_MARK_SLOT, flexShrink: 0, padding: 2 }}
    >
      <If
        when={props.kind() === 'blocked'}
        else={
          <View
            accessibilityElementsHidden
            style={{
              width: 16,
              height: 16,
              animationName: props.kind() === 'working' && !reduceMotion() ? 'pulse' : 'none',
              animationDuration: SIDEBAR_SPIN_MS,
              animationTimingFunction: 'ease-in-out',
              animationIterationCount: 'infinite',
              animationFrameRate: 30,
            }}
          >
            <Canvas
              style={[{ width: 16, height: 16 }, { pointerEvents: 'none' }]}
              draw={(cx) => {
                cx.lineCap = 'round';
                cx.lineJoin = 'round';
                cx.lineWidth = 1.3;
                cx.strokeStyle = color();
                cx.stroke(shapePath(shape()));
              }}
            />
          </View>
        }
      >
        <SidebarStatusMark kind={() => 'blocked'} />
      </If>
    </View>
  );
}
