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
import { UiError } from './text-value.ts';

export const maxBakaAvatarBytes = 1024 * 1024;

export async function readBakaAvatarImage({
  file,
  type,
}: Pick<PickedFile, 'file' | 'type'>): Promise<string> {
  if (!file || file.size > maxBakaAvatarBytes) {
    throw new UiError('Avatar image must be 1 MiB or smaller.');
  }
  if (!file.size || !['image/png', 'image/jpeg', 'image/gif', 'image/webp'].includes(type)) {
    throw new UiError('This file is not a supported image.');
  }
  const bytes = Buffer.from(await file.arrayBuffer());
  return `data:${type};base64,${bytes.toString('base64')}`;
}
