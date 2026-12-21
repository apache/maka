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

import { Canvas, View } from 'nsh';

export function PairingCode(props: { grid: Uint8Array[] | null | undefined }) {
  const code = () => props.grid;
  const moduleSize = () => Math.max(2, Math.min(5, Math.floor(320 / ((code()?.length ?? 0) + 8))));
  return (
    <If when={code()}>
      <View style={{ alignItems: 'center', paddingVertical: 8 }}>
        <Canvas
          accessibilityElementsHidden
          style={{
            width: (code()!.length + 8) * moduleSize(),
            height: (code()!.length + 8) * moduleSize(),
          }}
          draw={(ctx) => {
            const grid = code();
            if (!grid) return;
            const size = moduleSize();
            const total = (grid.length + 8) * size;
            ctx.fillStyle = '#ffffff';
            ctx.fillRect(0, 0, total, total);
            ctx.fillStyle = '#111111';
            for (let y = 0; y < grid.length; y++) {
              for (let x = 0; x < grid.length; x++) {
                if (grid[y]![x]) {
                  ctx.fillRect((x + 4) * size, (y + 4) * size, size, size);
                }
              }
            }
          }}
        />
      </View>
    </If>
  );
}
