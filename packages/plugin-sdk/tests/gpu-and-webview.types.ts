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

import {
  GpuDevice,
  GpuScene,
  buildSpaceWebUrl,
  buildWebViewSpaceBridgeScript,
  createBoxMesh,
  createCapsuleMesh,
  createSphereMesh,
  createTileGridMesh,
  defineSpace,
  type GpuCommandBatch,
  type SpaceUiRuntime,
} from '@maka-agent/plugin-sdk';

export const runtimeKind: SpaceUiRuntime = 'webview';

export const webviewSpace = defineSpace<
  { ready: boolean },
  Record<string, unknown>,
  { ready: boolean }
>({
  id: 'webgl-demo',
  uiRuntime: runtimeKind,
  uiEntry: 'web/index.html',
  initialState: () => ({ ready: true }),
  projectForSeat: (state) => ({ view: state, legalActions: [], turn: '1' }),
  actions: {},
});

export function buildDemoBatch(): GpuCommandBatch {
  const device = new GpuDevice();
  const scene = new GpuScene(device);
  scene.registerMesh('box', createBoxMesh());
  scene.registerMesh('sphere', createSphereMesh());
  scene.registerMesh('capsule', createCapsuleMesh());
  scene.registerMesh('grid', createTileGridMesh(8, 8));
  scene.addMeshInstance('box', { position: [0, 1, 0] });
  scene.drawSprite({ x: 0, y: 0, width: 0.2, height: 0.2, color: [1, 1, 1, 1] });
  return scene.render();
}

export const url: string = buildSpaceWebUrl('webgl-demo', 'index.html');
export const bootstrap: string = buildWebViewSpaceBridgeScript({
  locale: 'en',
  spaceId: 'webgl-demo',
  roomId: 'room-1',
  runtime: 'webview',
});
