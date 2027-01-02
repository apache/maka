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

import { Buffer } from 'buffer';
import type { PickedFile } from 'nsh';
import type { BakaAvatarColor, BakaAvatar } from '../../packages/plugin-sdk/src/generated/runtime';

export const defaultBakaAvatar = {
  kind: 'preset',
  shape: 'classic',
  color: 'sky',
} satisfies BakaAvatar;

export const avatarPalettes = {
  sky: ['#b8d8f4', '#6794c9', '#527fb5', '#4a73a5'],
  coral: ['#f3c2ac', '#d2846e', '#c16f59', '#ae6450'],
  mint: ['#b3dabd', '#6ca684', '#568e70', '#42795c'],
  amber: ['#f4d7a0', '#cfa05b', '#bc8745', '#9b6c32'],
  grape: ['#cec6ef', '#8d82c4', '#7b6fb4', '#685c9c'],
  teal: ['#afe0dc', '#5c9ea3', '#47878e', '#35717b'],
  berry: ['#efbecb', '#c57e91', '#b0697d', '#985669'],
  slate: ['#c5d5e4', '#7b8ea3', '#677f98', '#536b85'],
} satisfies Record<BakaAvatarColor, [string, string, string, string]>;

export const maxBakaAvatarBytes = 1024 * 1024;

type AvatarImageError =
  | 'Avatar image must be 1 MiB or smaller.'
  | 'This file is not a supported image.';

export async function readBakaAvatarImage(
  { file, type }: Pick<PickedFile, 'file' | 'type'>,
  ImageError: new (key: AvatarImageError) => Error = Error,
): Promise<string> {
  if (!file || file.size > maxBakaAvatarBytes) {
    throw new ImageError('Avatar image must be 1 MiB or smaller.');
  }
  if (!file.size || !['image/png', 'image/jpeg', 'image/gif', 'image/webp'].includes(type)) {
    throw new ImageError('This file is not a supported image.');
  }
  const bytes = Buffer.from(await file.arrayBuffer());
  return `data:${type};base64,${bytes.toString('base64')}`;
}
