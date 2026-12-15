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

import { cleanup, Clipboard } from 'nsh';
import { tr } from './locale';
import { showToast } from './state/hostPool';
import { hapticSelection } from './state/preferences';

export function createTextCopy() {
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  return async (value: string, success: string) => {
    if (!alive || !value) return;
    try {
      const result = await Clipboard.writeText(value);
      if (!alive) return;
      if (result === 'written') {
        hapticSelection();
        showToast(success);
      } else if (result === 'failed') showToast(tr('Could not copy to the clipboard.'));
    } catch (cause) {
      console.warn('Could not copy to clipboard', cause);
      if (alive) showToast(tr('Could not copy to the clipboard.'));
    }
  };
}
