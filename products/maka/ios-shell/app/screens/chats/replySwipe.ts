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

export const replyDistance = 80;

export function createReplySwipe(canReply: () => boolean, tick: () => void) {
  let origin: number | undefined;
  let ticked = false;
  function update(dx: number) {
    if (!ticked && dx <= -replyDistance && canReply()) {
      ticked = true;
      tick();
    }
  }
  return {
    start(x: number, dx: number) {
      origin = x;
      ticked = false;
      update(dx);
    },
    move(pageX: number) {
      if (origin !== undefined) update(pageX - origin);
    },
    end(dx: number, cancelled: boolean) {
      if (origin === undefined) return false;
      origin = undefined;
      if (cancelled || dx > -replyDistance || !canReply()) return false;
      update(dx);
      return true;
    },
  };
}
