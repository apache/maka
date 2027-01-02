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

import { effect, Image, signal, untracked, View, type StyleProp, type ViewStyle } from 'nsh';
import { frameResult, liveImageUri, type LiveFrames, type LiveImageFrame } from '../liveFrames';

export function LiveImage(props: {
  frame?: LiveImageFrame | null;
  onLoad?(event: { width: number; height: number }): void;
  onError?(event: { message: string }): void;
  style?: StyleProp<ViewStyle>;
}) {
  let nextId = 0;
  const frames = signal<LiveFrames>({});
  const entries = () => {
    const { shown, pending } = frames();
    return shown ? (pending ? [shown, pending] : [shown]) : pending ? [pending] : [];
  };

  effect(() => {
    const frame = props.frame;
    untracked(() => {
      if (!frame) {
        frames.set({});
        return;
      }
      let uri: string;
      try {
        uri = liveImageUri(frame);
      } catch (error) {
        frames.set({});
        props.onError?.({ message: error instanceof Error ? error.message : String(error) });
        return;
      }
      frames.set({ shown: frames().shown, pending: { id: ++nextId, uri } });
    });
  });

  function settle(id: number, result: 'load' | 'error') {
    const current = untracked(frames);
    frames.set(frameResult(current, id, result));
    return (current.pending ?? current.shown)?.id === id;
  }

  return (
    <View
      style={[
        { width: '100%', height: '100%', position: 'relative', overflow: 'hidden' },
        props.style,
      ]}
    >
      <Each of={entries()} key={(entry) => entry.id}>
        {(entry) => {
          const { id, uri } = untracked(entry);
          return (
            <Image
              src={uri}
              fadeDuration={0}
              style={{
                position: 'absolute',
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                width: '100%',
                height: '100%',
                objectFit: 'contain',
                pointerEvents: 'none',
                opacity: frames().shown?.id === id ? 1 : 0,
              }}
              onLoad={({ size }) => {
                if (settle(id, 'load')) props.onLoad?.({ width: size.width, height: size.height });
              }}
              onError={({ message }) => {
                if (settle(id, 'error')) props.onError?.({ message });
              }}
            />
          );
        }}
      </Each>
    </View>
  );
}
