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
