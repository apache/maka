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
  createSpaceClient,
  defineSpace,
  type GlobalSpaceBridge,
  type SpaceSeat,
} from '@maka-agent/plugin-sdk';
import {
  type AudioTrack,
  type VideoTrack,
  createSpaceClient as createRtcClient,
} from '@maka-agent/plugin-sdk/rtc';

export async function publish(bridge: GlobalSpaceBridge) {
  const { media } = createRtcClient(bridge);
  const [microphone] = await media.listMicrophones();
  const audio: AudioTrack = await media.publishTrack('audio', microphone?.id);
  const video: VideoTrack = await media.publishTrack('video');
  // @ts-expect-error Microphone IDs only apply to audio tracks.
  await media.publishTrack('video', microphone.id);
  return { audio, video };
}

interface CounterState {
  count: number;
}

interface CounterView {
  count: number;
  viewer: string;
}

export const counterSpace = defineSpace<CounterState, { initial?: number }, CounterView>({
  id: 'counter',
  initialState(config) {
    return { count: config.initial ?? 0 };
  },
  projectForSeat(state, seat: SpaceSeat) {
    return {
      view: { count: state.count, viewer: seat.seatId },
      legalActions: [{ action: 'increment' }],
      turn: String(state.count),
    };
  },
  actions: {
    increment: {
      description: 'Increment counter',
      schema: { type: 'object', properties: { delta: { type: 'integer' } } },
      handle(state, _seat, input: { delta?: number }) {
        state.count += input.delta ?? 1;
      },
    },
  },
});

export function connectCounter(bridge: GlobalSpaceBridge) {
  const client = createSpaceClient<CounterView>(bridge);
  client.onSnapshot((snap) => {
    const _n: number = snap.view.count;
    void _n;
  });
  return client;
}

export async function award(bridge: GlobalSpaceBridge) {
  const { modelShare } = createSpaceClient(bridge);
  const { connections } = await modelShare.listShareableModels();
  const [connection] = connections;
  const invite = await modelShare.createInvite({
    models: [{ connectionId: connection.connectionId, modelId: connection.models[0].id }],
    tokenLimit: 50_000_000,
  });
  const updated = await modelShare.updateShareLimit({ shareId: invite.shareId, tokenLimit: null });
  // @ts-expect-error Only creation returns a ticket.
  updated.inviteToken;
  // @ts-expect-error A prize requires an explicit selection.
  await modelShare.createInvite({ label: 'prize' });
  return window.SpaceBridge.modelShare.acceptInvite({ inviteToken: invite.inviteToken });
}
