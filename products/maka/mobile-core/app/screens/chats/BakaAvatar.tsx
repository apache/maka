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
  Canvas,
  Image,
  View,
  cleanup,
  computed,
  effect,
  lifecycle,
  reduceMotion,
  signal,
  token,
  untracked,
} from 'nsh';
import { AvatarStillImage, drawBakaFace } from '../../../../workbench/app/BakaAvatarArt';
import { defaultBakaAppearance } from '../../../../workbench/app/bakaAppearance';
import {
  createBakaAvatarDriver,
  createBakaAvatarMotion,
  sampleBakaAvatarPose,
} from '../../../../workbench/app/bakaAvatarMotion';
import {
  customAvatarImage,
  visualState,
  type BakaAvatarState,
} from '../../../../workbench/app/bakaAvatarState';
import { subscribeStreamFrame } from '../../../../workbench/app/streamPacing';

export function BakaAvatar(props: {
  portrait?: typeof defaultBakaAppearance.avatar;
  state: BakaAvatarState;
  size: number;
  active?: () => boolean;
}) {
  const avatar = () => props.portrait ?? defaultBakaAppearance.avatar;
  const visible = () => !!props.active?.() && lifecycle() === 'active';
  const still = () => !visible() || reduceMotion();
  const image = computed(() => {
    const value = avatar();
    return value.kind === 'custom'
      ? customAvatarImage(value, visualState(props.state), still())
      : null;
  });
  // The grid and Me row are static. A remounted title resumes sustained work,
  // not a failure or unread burst that happened before it became visible.
  const pose = props.active
    ? animatedPose(
        () => props.state,
        visible,
        () => avatar().kind === 'custom',
      )
    : () => sampleBakaAvatarPose(createBakaAvatarMotion(props.state), true);
  const size = props.size;
  const pad = props.active ? Math.ceil(size * 0.25) : 0;
  return (
    <View
      accessibilityElementsHidden
      style={{ width: size, height: size, flexShrink: 0, pointerEvents: 'none' }}
    >
      <If
        when={image()}
        else={
          <Canvas
            style={{
              position: 'absolute',
              left: -pad,
              top: -pad,
              width: size + 2 * pad,
              height: size + 2 * pad,
            }}
            draw={(cx) => {
              const value = avatar();
              if (value.kind !== 'preset') return;
              cx.translate(pad, pad);
              cx.scale(size / 24, size / 24);
              drawBakaFace(cx, value, pose(), token('warning'));
            }}
          />
        }
      >
        {(photo) => (
          <View
            style={{
              width: size,
              height: size,
              borderRadius: size / 2,
              overflow: 'hidden',
              transform: [{ translateY: (pose().dy * size) / 24 }],
            }}
          >
            <If when={photo().play} else={<AvatarStillImage src={photo().src} size={size} />}>
              <Image
                src={photo().src}
                fadeDuration={0}
                style={{ width: size, height: size, objectFit: 'cover' }}
              />
            </If>
          </View>
        )}
      </If>
    </View>
  );
}

function animatedPose(state: () => BakaAvatarState, visible: () => boolean, custom: () => boolean) {
  const tick = signal(0);
  const driver = createBakaAvatarDriver({
    initialState: untracked(state),
    isVisible: () => false,
    isReducedMotion: reduceMotion,
    isCustom: custom,
    subscribeFrame: subscribeStreamFrame,
    onFrame: tick.set,
  });
  effect(() => {
    driver.sync(state(), reduceMotion(), visible());
    tick.set(untracked(tick) + 1);
  });
  cleanup(driver.stop);
  return computed(() => {
    tick();
    return sampleBakaAvatarPose(driver.engine, reduceMotion() || !visible());
  });
}
