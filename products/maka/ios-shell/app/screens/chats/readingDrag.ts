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

// List deltas exclude anchor corrections, but animated jumps and momentum still emit them.
export function createReadingDrag() {
  let travel: number | undefined;
  return {
    start() {
      travel = 0;
    },
    end() {
      travel = undefined;
    },
    move(folded: boolean, delta: number, offset: number, end: number) {
      if (travel === undefined || end <= 1 || !delta) return folded;
      const clamp = (y: number) => Math.max(0, Math.min(y, end));
      const dy = clamp(offset) - clamp(offset - delta);
      travel = folded ? Math.min(0, travel + dy) : Math.max(0, travel + dy);
      if (folded ? travel <= -16 || (dy < 0 && offset <= 1) : travel >= 44) {
        travel = 0;
        return !folded;
      }
      return folded;
    },
  };
}
