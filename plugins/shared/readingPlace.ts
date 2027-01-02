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

/** How far a page was scrolled, kept while the page itself is not drawn. */
export type ReadingPlace = {
  /** Where the page starts: undefined at the top. */
  start(): { x: number; y: number } | undefined;
  keep(offset: { x: number; y: number }): void;
};

const kept = new WeakMap<object, Map<string, { x: number; y: number }>>();

/** The place of one `part` of `owner`; it is forgotten together with its owner. */
export function readingPlace(owner: object, part: string): ReadingPlace {
  let left = false;
  return {
    start: () => kept.get(owner)?.get(part),
    keep({ x, y }) {
      // A page still loading is too short to scroll and reports its top.
      left ||= x > 0 || y > 0;
      if (!left) return;
      let places = kept.get(owner);
      if (!places) kept.set(owner, (places = new Map()));
      if (x > 0 || y > 0) places.set(part, { x, y });
      else places.delete(part);
    },
  };
}
