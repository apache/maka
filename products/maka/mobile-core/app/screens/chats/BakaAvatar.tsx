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

import { Canvas, View, computed, effect, signal } from 'nsh';
import { AvatarStillImage, face } from '../../../../workbench/app/BakaAvatarArt';
import { defaultBakaAppearance } from '../../../../workbench/app/bakaAppearance';
import {
  createBakaAvatarMotion,
  sampleBakaAvatarPose,
} from '../../../../workbench/app/bakaAvatarMotion';
import {
  customAvatarImage,
  visualState,
  type BakaAvatarState,
} from '../../../../workbench/app/bakaAvatarState';
import { hostBakaAvatar } from '../../state/sessions';

export function BakaAvatar(props: {
  rootId: string;
  state: BakaAvatarState;
  size: number;
  retain?: boolean;
}) {
  const portrait = signal<{ id: string; value: typeof defaultBakaAppearance.avatar }>();
  effect(() => {
    const id = props.rootId;
    const value = hostBakaAvatar(id);
    if (value) portrait.set({ id, value });
    else if (!props.retain) portrait.set(undefined);
  });
  const avatar = () => {
    const last = portrait();
    return last?.id === props.rootId ? last.value : defaultBakaAppearance.avatar;
  };
  const image = computed(() => {
    const value = avatar();
    return value.kind === 'custom'
      ? customAvatarImage(value, visualState(props.state), true).src
      : null;
  });
  const size = props.size;
  return (
    <View
      accessibilityElementsHidden
      style={{ width: size, height: size, flexShrink: 0, pointerEvents: 'none' }}
    >
      <If
        when={!!image()}
        else={
          <Canvas
            style={{ width: size, height: size }}
            draw={(cx) => {
              const value = avatar();
              if (value.kind !== 'preset') return;
              cx.scale(size / 24, size / 24);
              face(cx, value, sampleBakaAvatarPose(createBakaAvatarMotion(props.state), true));
            }}
          />
        }
      >
        <View style={{ width: size, height: size, borderRadius: size / 2, overflow: 'hidden' }}>
          <AvatarStillImage src={image()!} size={size} />
        </View>
      </If>
    </View>
  );
}
