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

import { mount, platform, signal, Text, View } from 'nsh';

function App() {
  if (platform.os !== 'ios' || Number(platform.version) < 26) {
    throw new Error('Glass containers require an iOS 26+ Simulator');
  }
  const clipped = signal(false);
  const hits = signal('');
  return (
    <View style={{ flex: 1, paddingTop: 120, alignItems: 'center', gap: 24 }}>
      <View style={{ width: 200, height: 64 }}>
        <View
          testID="underlay"
          role="button"
          onPress={() => hits.update((s) => s + 'B')}
          style={{ position: 'absolute', left: 112, top: 8, width: 64, height: 48 }}
        >
          <Text>Back</Text>
        </View>
        <View
          style={{
            width: 100,
            height: 64,
            glassContainerSpacing: 16,
            overflow: clipped() ? 'hidden' : 'visible',
            pointerEvents: 'box-none',
          }}
        >
          <View
            role="button"
            onPress={() => hits.update((s) => s + 'F')}
            style={{
              position: 'absolute',
              left: 76,
              top: 8,
              width: 112,
              height: 48,
              borderRadius: 24,
              glassEffect: 'regular interactive',
            }}
          >
            <Text>Front</Text>
          </View>
        </View>
      </View>
      <View
        role="button"
        testID="clip"
        onPress={() => clipped.update((v) => !v)}
        style={{ width: 120, height: 48 }}
      >
        <Text>{clipped() ? 'hidden' : 'visible'}</Text>
      </View>
      <Text>{'hits:' + hits()}</Text>
    </View>
  );
}

mount(App);
