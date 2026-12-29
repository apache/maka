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

import { Text } from 'nsh';
import { tr } from './locale';
import { Button, C, captionTextStyle, quietFocusStyle, useBakaNavigation } from './ui';

export function CollapsedBakaNeedsYou() {
  const target = useBakaNavigation();
  if (!target) return null;
  return (
    <If when={target.needsYou()}>
      <Button
        accessibilityLabel={tr('Needs you')}
        onPress={target.showSidebar}
        focusStyle={quietFocusStyle()}
        style={{
          alignSelf: 'flex-start',
          height: 26,
          paddingHorizontal: 8,
          justifyContent: 'center',
        }}
      >
        <Text style={{ ...captionTextStyle, color: C.warning }}>{tr('Needs you')}</Text>
      </Button>
    </If>
  );
}
