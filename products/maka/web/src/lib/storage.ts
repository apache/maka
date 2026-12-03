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

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  if (unit === 0) return `${Math.round(value)} B`;
  if (value >= 100) return `${value.toFixed(0)} ${units[unit]}`;
  if (value >= 10) return `${value.toFixed(1)} ${units[unit]}`;
  return `${value.toFixed(2)} ${units[unit]}`;
}

export interface StorageSegments {
  activePct: number;
  orphanPct: number;
  reclaimablePct: number;
}

/**
 * Computes proportional stacked-bar percentages for the mirror database footprint:
 * active hosts' share of live pages, revoked/orphan hosts' share of live pages,
 * and reclaimable SQLite freelist pages.
 */
export function computeStorageSegments(input: {
  mirrorActiveBytes: number;
  mirrorReclaimableBytes: number;
  totalContentBytes: number;
  orphanContentBytes: number;
}): StorageSegments {
  const activeBytes = Math.max(0, input.mirrorActiveBytes);
  const reclaimableBytes = Math.max(0, input.mirrorReclaimableBytes);
  const totalPagesBytes = activeBytes + reclaimableBytes;
  if (totalPagesBytes <= 0) {
    return { activePct: 0, orphanPct: 0, reclaimablePct: 0 };
  }
  const orphanShare =
    input.totalContentBytes > 0
      ? Math.min(1, Math.max(0, input.orphanContentBytes / input.totalContentBytes))
      : 0;
  const orphanActiveBytes = activeBytes * orphanShare;
  const liveActiveBytes = activeBytes - orphanActiveBytes;
  return {
    activePct: (liveActiveBytes / totalPagesBytes) * 100,
    orphanPct: (orphanActiveBytes / totalPagesBytes) * 100,
    reclaimablePct: (reclaimableBytes / totalPagesBytes) * 100,
  };
}
