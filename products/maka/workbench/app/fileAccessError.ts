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

import { signal } from 'nsh';
import type { MessageKey } from './locale';
import { createText, errorMessage, errorText, type UiText } from './text';

/** An error line that knows whether its current text is a denied file read. */
export function createFileAccessError() {
  const text = createText();
  const denied = signal(false);
  const read = () => text();
  read.set = (value: UiText) => {
    denied.set(false);
    text.set(value);
  };
  read.fail = (reason: unknown, fallback: MessageKey) => {
    read.set(errorText(reason, fallback));
    denied.set(errorMessage(reason) === 'selected_file_permission_denied');
  };
  read.permissionDenied = () => denied();
  read.clearDenied = () => {
    if (denied()) read.set('');
  };
  return read;
}
