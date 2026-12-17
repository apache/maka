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

import { cleanup, effect, signal, type ViewRef } from 'nsh';
import { iosAttachments } from 'maka/host';
import { activeHostInfo } from '../../state/hostPool';

export function dragScope(root: string, session: string) {
  const generation = activeHostInfo(root)?.generation;
  return generation === undefined ? undefined : JSON.stringify([root, session, generation]);
}

type Interaction =
  | { scope: string; key: string; event?: (key: string) => void }
  | { image: string };

export function chatDrag(binding: () => Interaction | undefined) {
  const mounted = signal<ViewRef>();
  effect(() => {
    const view = mounted();
    if (!view) return;
    const item = binding();
    if (!item) return;
    if ('image' in item) void iosAttachments.imageDrag(view, item.image);
    else void iosAttachments.referenceDrag(view, item.scope, item.key, item.event);
    cleanup(() => void iosAttachments.referenceDrag(view, '', '', undefined));
  });
  return (view: ViewRef) => mounted.set(view);
}
