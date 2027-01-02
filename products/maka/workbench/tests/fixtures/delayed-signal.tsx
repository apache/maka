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

import { mount, signal, Text, View } from 'nsh';
import { delayed } from '../../app/delayed';
import { Button } from '@maka-agent/ui';

function Fixture() {
  const workerFrame = signal<{ activity: 'idle' | 'working'; seq: number }>({
    activity: 'idle',
    seq: 0,
  });
  const delayedShown = delayed(() => workerFrame().activity === 'working', 200);

  return (
    <View style={{ padding: 12, gap: 8 }}>
      <Text>{`delayed-shown:${delayedShown()}`}</Text>
      <Button
        accessibilityLabel="Churn Working Frame"
        onPress={() =>
          workerFrame.set({
            activity: 'working',
            seq: workerFrame().seq + 1,
          })
        }
      >
        <Text>Churn Working Frame</Text>
      </Button>
      <Button
        accessibilityLabel="Set Worker Idle"
        onPress={() =>
          workerFrame.set({
            activity: 'idle',
            seq: workerFrame().seq + 1,
          })
        }
      >
        <Text>Set Worker Idle</Text>
      </Button>
    </View>
  );
}

mount(() => <Fixture />);
