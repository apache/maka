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

import { open, test } from 'nsh/test';

test('a rectangular glass container clips overflow hits only while hidden', async () => {
  const app = await open('./App.tsx');
  // Aim at the same point (144, 32), outside the 100pt container. UIKit picks the winner.
  await app.waitFor('text:visible');
  await app.press('id:underlay');
  await app.waitFor('text:hits:F');
  await app.press('id:clip');
  await app.waitFor('text:hidden');
  await app.press('id:underlay');
  await app.waitFor('text:hits:FB');
  await app.press('id:clip');
  await app.waitFor('text:visible');
  await app.press('id:underlay');
  await app.waitFor('text:hits:FBF');
});
