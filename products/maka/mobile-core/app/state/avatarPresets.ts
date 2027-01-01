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

import type { BakaAvatar } from '../../../workbench/app/bakaAppearance';

export const shapes = [
  ['classic', 'Classic'],
  ['cloud', 'Cloud'],
  ['ghost', 'Ghost'],
  ['cat', 'Cat'],
  ['sprout', 'Sprout'],
  ['pebble', 'Pebble'],
  ['flower', 'Flower'],
  ['robot', 'Robot'],
] as const;
export const colors = [
  ['sky', 'Sky'],
  ['coral', 'Coral'],
  ['mint', 'Mint'],
  ['amber', 'Amber'],
  ['grape', 'Grape'],
  ['teal', 'Teal'],
  ['berry', 'Berry'],
  ['slate', 'Slate'],
] as const;

// Stable row-major resource IDs, one-based (0 means no preset at the C boundary).
export function presetID(avatar: Extract<BakaAvatar, { kind: 'preset' }>) {
  const row = shapes.findIndex(([shape]) => shape === avatar.shape);
  const column = colors.findIndex(([color]) => color === avatar.color);
  if (row < 0 || column < 0) throw new Error('Unknown Baka preset');
  return 1 + row * colors.length + column;
}
