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

import { useId } from 'react';

// Official Maka mark strokes (16x16 grid), matching products/maka/workbench/app/QuickBar.tsx.
const MAKA_MARK_PATH = 'M6.1 1.3h3.8 M1.35 14.35 8 3.55l6.65 10.8 M4.95 8.5 8 13.6l3.05-5.1';

export function MakaMark(props: { size?: number; className?: string }) {
  const size = props.size ?? 20;
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
      className={props.className}
    >
      <path
        d={MAKA_MARK_PATH}
        stroke="var(--maka-brand)"
        strokeWidth="1.45"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/**
 * New-conversation hero mark matching Desktop Workbench's HeroMark:
 * muted strokes fading smoothly to transparent toward the greeting below.
 */
export function HeroMark(props: { size?: number; className?: string }) {
  const size = props.size ?? 44;
  const gradientId = useId();
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
      className={props.className}
    >
      <defs>
        <linearGradient id={gradientId} x1="0" y1="1" x2="0" y2="15" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="var(--maka-muted)" stopOpacity="0.9" />
          <stop offset="100%" stopColor="var(--maka-muted)" stopOpacity="0" />
        </linearGradient>
      </defs>
      <path
        d={MAKA_MARK_PATH}
        stroke={`url(#${gradientId})`}
        strokeWidth="1.6"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}
