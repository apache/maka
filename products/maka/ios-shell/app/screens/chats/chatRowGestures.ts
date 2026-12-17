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

export const actionWidth = 72;

export function revealOffset(x: number, archived: boolean) {
  if (x <= -actionWidth * 0.6) return -2 * actionWidth;
  if (!archived && x >= actionWidth * 0.5) return actionWidth;
  return 0;
}

export function rowReveal() {
  let close: (() => void) | undefined;
  const dismiss = () => {
    if (!close) return false;
    const hide = close;
    close = undefined;
    hide();
    return true;
  };
  return {
    dismiss,
    reveal(hide: () => void) {
      if (close !== hide) dismiss();
      close = hide;
    },
    forget(hide: () => void) {
      if (close === hide) close = undefined;
    },
  };
}
