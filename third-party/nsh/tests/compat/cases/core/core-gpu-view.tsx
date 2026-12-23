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

import { MediaSurface as RootMediaSurface, Text, View, gpuView } from "nsh";
import { MediaSurface } from "nsh/rtc";

const Scene = gpuView("test/scene", { props: [] });

export default function App() {
  if (MediaSurface !== RootMediaSurface) throw new Error("MediaSurface identity mismatch");
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Scene testID="scene" style={{ width: 200, height: 100, padding: 10 }}>
        <Text testID="label">Over the scene</Text>
      </Scene>
      <MediaSurface
        testID="camera"
        trackId="local"
        fit="cover"
        mirror
        style={{ width: 160, height: 90 }}
      >
        <Text>Local camera</Text>
      </MediaSurface>
    </View>
  );
}
