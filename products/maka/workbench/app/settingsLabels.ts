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

import { tr } from './locale';

export function providerLabel(label: string): string {
  switch (label) {
    case 'ChatGPT Subscription':
    case 'Chat Completions':
    case 'Responses':
    case 'Anthropic Messages':
      return tr(label);
    case 'MiniMax 中国站':
      return tr('{provider} (China)', { provider: 'MiniMax' });
    default:
      return label.endsWith(' (China)')
        ? tr('{provider} (China)', { provider: label.slice(0, -8) })
        : label;
  }
}
