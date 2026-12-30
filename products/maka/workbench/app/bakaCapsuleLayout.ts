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

import type { BakaWorkbench } from './bakaWorkbench';

const capsuleTop = 12;
const avatarSize = 38;

export function bakaCapsuleLayout(work: BakaWorkbench, rootId: string) {
  const computers = work.computers();
  const multi = computers.length > 1;
  const showAvatar = work.appearance(rootId).showCapsuleAvatar;
  const bodyHeight = multi ? 42 : 32;
  const overlap = multi ? 8 : 6;
  const height = bodyHeight + (showAvatar ? avatarSize - overlap : 0);
  return {
    top: capsuleTop,
    avatarSize,
    computers,
    multi,
    showAvatar,
    bodyHeight,
    overlap,
    height,
    inset: capsuleTop + height + 6,
  };
}

export function bakaCapsuleColors(dark: boolean) {
  return dark
    ? {
        tint: '#14141897',
        hoverTint: '#24262fa3',
        activeTint: '#2e313cac',
        border: '#ffffff1a',
        hoverBorder: '#ffffff2e',
        activeBorder: '#ffffff3b',
        highlight: '#ffffff24',
        text: '#fffffff7',
      }
    : {
        tint: '#ffffff80',
        hoverTint: '#f2f4f894',
        activeTint: '#e6ebf2a3',
        border: '#0000000f',
        hoverBorder: '#0000001f',
        activeBorder: '#00000029',
        highlight: '#ffffff8c',
        text: '#000000eb',
      };
}
