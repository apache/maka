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
type Interaction =
  | { scope: string; key: string; event?: (key: string) => void }
  | { image: string };

function reportDragError(cause: unknown) {
  console.warn('Could not update chat drag interaction', cause);
}

async function installDrag(view: ViewRef, item: Interaction) {
  if ('image' in item) return iosAttachments.imageDrag(view, item.image);
  return iosAttachments.referenceDrag(view, item.scope, item.key, item.event);
}

export function chatDrag(binding: () => Interaction | undefined) {
  const mounted = signal<ViewRef>();
  effect(() => {
    const view = mounted();
    if (!view) return;
    const item = binding();
    if (!item) return;
    cleanup(
      () => void iosAttachments.referenceDrag(view, '', '', undefined).catch(reportDragError),
    );
    void installDrag(view, item).catch(reportDragError);
  });
  return (view: ViewRef) => mounted.set(view);
}
