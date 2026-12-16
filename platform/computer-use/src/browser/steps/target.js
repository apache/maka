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

function target(child) {
  if (!this.isConnected || this.closest('[inert], [aria-disabled="true"], [aria-hidden="true"]') ||
      this.matches(':disabled')) return null;
  const style = getComputedStyle(this);
  if (style.pointerEvents === 'none' || style.visibility !== 'visible' || Number(style.opacity) === 0)
    return null;
  for (const rect of this.getClientRects()) {
    const left = Math.max(0, rect.left);
    const top = Math.max(0, rect.top);
    const right = Math.min(innerWidth, rect.right);
    const bottom = Math.min(innerHeight, rect.bottom);
    if (right <= left || bottom <= top) continue;
    const x = child ? rect.left + this.clientLeft + child[0] : (left + right) / 2;
    const y = child ? rect.top + this.clientTop + child[1] : (top + bottom) / 2;
    let hit = document.elementFromPoint(x, y);
    while (hit && hit !== this && !this.contains(hit) && hit.shadowRoot) {
      const nested = hit.shadowRoot.elementFromPoint(x, y);
      if (nested === hit) break;
      hit = nested;
    }
    if (hit && this.contains(hit)) return [x, y];
  }
  return null;
}
