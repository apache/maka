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

import { cleanup, effect, signal } from 'nsh';
import { MOTION_TOKENS } from '../tokens/index.ts';
import { createDelayedLoadingController } from './recipes.ts';

/**
 * Delays showing an async loading indicator by `delay` (default 300ms) so fast
 * tasks never flash a 1-frame spinner, and once shown holds it for at least `minHold`
 * (default 500ms).
 */
export function useDelayedLoading(
  loading: () => boolean,
  options?: { delay?: number; minHold?: number },
): () => boolean {
  const shown = signal(false);
  const controller = createDelayedLoadingController({
    delay: options?.delay ?? MOTION_TOKENS.feedbackDelay,
    minHold: options?.minHold ?? MOTION_TOKENS.feedbackMin,
    onChange: (visible) => shown.set(visible),
  });

  effect(() => {
    controller.setLoading(loading());
  });
  cleanup(() => controller.dispose());

  return shown;
}
