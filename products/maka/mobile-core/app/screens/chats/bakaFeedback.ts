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

import type { HostConnectionProgress } from '../../state/hostPool';

export type Feedback = HostConnectionProgress | 'online' | 'offline' | 'error' | 'confirmed';
export function connecting(value: Feedback): value is HostConnectionProgress {
  return value === 'connecting' || value === 'reconnecting';
}

export function disconnected(value: Feedback) {
  return value === 'offline' || value === 'error';
}

export function connectionAnnouncements(announce: (message: string) => void) {
  let previous: string | undefined;
  let wasOnline: boolean | undefined;
  return (online: boolean, message: string | undefined) => {
    const notify = online ? wasOnline === false : message !== previous;
    previous = message;
    wasOnline = online;
    if (notify && message) announce(message);
  };
}

export function bakaReconnectPrimary(
  feedback: Feedback,
  online: boolean,
  hasDraft: boolean,
  retryAvailable: boolean,
) {
  if (online || hasDraft || (!connecting(feedback) && !disconnected(feedback))) return;
  return retryAvailable ? 'reconnect' : 'reconnecting';
}

// NavStack replaces the cold page as soon as the conversation is usable.
export function connectionFeedback(
  show: (value: Feedback) => void,
  timing: { feedbackDelay: number; feedbackMin: number; confirmation: number },
) {
  let host: string | undefined;
  let current: Feedback = 'online';
  let since: number | undefined;
  let visibleUntil = 0;

  function display(value: Feedback) {
    current = value;
    show(value);
  }
  return (id: string | undefined, next: Exclude<Feedback, 'confirmed'>) => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const now = Date.now();
    if (host !== id) {
      host = id;
      since = undefined;
      visibleUntil = 0;
      display(disconnected(next) ? next : 'online');
    }
    const finish = () => {
      since = undefined;
      if (next === 'online' && connecting(current)) {
        display('confirmed');
        timer = setTimeout(() => display('online'), timing.confirmation);
      } else {
        if (connecting(next) && !connecting(current))
          visibleUntil = Date.now() + timing.feedbackMin;
        display(next);
      }
    };
    if (next !== 'online' && (current === 'online' || current === 'confirmed')) {
      since ??= now;
      timer = setTimeout(finish, Math.max(0, since + timing.feedbackDelay + 1 - now));
    } else if (!connecting(next) && visibleUntil > now) {
      timer = setTimeout(finish, visibleUntil - now);
    } else finish();
    return () => {
      if (timer !== undefined) clearTimeout(timer);
    };
  };
}
