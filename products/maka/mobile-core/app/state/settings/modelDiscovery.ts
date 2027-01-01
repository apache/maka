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

export function connectionModelCountLabel(
  row: { readonly discovery?: boolean; readonly enabledModelCount: number },
  formatCount: (count: number) => string,
): string | undefined {
  if (row.discovery === false && row.enabledModelCount === 0) return undefined;
  return formatCount(row.enabledModelCount);
}

export function classifyModelDiscoveryOutcome(result: {
  readonly kind: string;
}): 'ready' | 'empty' | 'failed' {
  if (result.kind === 'ready') return 'ready';
  if (result.kind === 'empty') return 'empty';
  return 'failed';
}
