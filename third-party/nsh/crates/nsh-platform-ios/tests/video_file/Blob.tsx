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

// Uses only bundled bytes, not the file grants of the path regression.
import { mount, signal, Text, Video, type VideoRef, View } from "nsh";

async function start() {
  const bytes = await (await fetch("asset:/clip.mp4")).arrayBuffer();
  const url = URL.createObjectURL(new Blob([bytes], { type: "video/mp4" }));
  const src = signal(url);
  const state = signal("loading");
  let player!: VideoRef;
  mount(() => (
    <View>
      <Video
        ref={player}
        src={src()}
        paused
        muted
        style={{ width: 96, height: 96 }}
        onLoad={() => {
          URL.revokeObjectURL(url);
          player.seek(2);
        }}
        onProgress={({ currentTime }) => {
          if (currentTime >= 1.9 && src() === url) src.set(url + "#retry");
        }}
        onError={({ message }) => state.set(src() !== url ? "retry: " + message : message)}
      />
      <Text>{state()}</Text>
    </View>
  ));
}

void start();
