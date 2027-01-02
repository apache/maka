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

import { Canvas, Path2D, type CanvasRenderingContext2D, type JSX } from 'nsh';
import { resolveGalleryIconPaths } from './iconPaths.ts';

/**
 * Standalone Canvas vector icon renderer for the Native UI Gallery.
 * Deliberately decoupled from workbench/app internals so the Gallery proves
 * @maka-agent/ui + UiContext.ui works cleanly in any independent host.
 */
export function GalleryIcon(props: {
  readonly name: string;
  readonly size?: number;
  readonly color?: string;
}): JSX.Element {
  const size = () => props.size ?? 14;
  const color = () => props.color ?? '#888888';
  const paths = () => resolveGalleryIconPaths(props.name);

  return (
    <Canvas
      style={{ width: size(), height: size(), flexShrink: 0 }}
      draw={(ctx: CanvasRenderingContext2D, dim: { width: number; height: number }) => {
        ctx.clearRect(0, 0, dim.width, dim.height);
        ctx.save();
        ctx.scale(dim.width / 24, dim.height / 24);
        ctx.strokeStyle = color();
        ctx.lineWidth = 1.85;
        ctx.lineCap = 'round';
        ctx.lineJoin = 'round';
        for (const d of paths()) {
          ctx.stroke(new Path2D(d));
        }
        ctx.restore();
      }}
    />
  );
}
