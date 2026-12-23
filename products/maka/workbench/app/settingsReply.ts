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

export const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

export function settingsValue(reply: unknown): unknown {
  const receipt = record(reply) && record(reply.receipt) ? reply.receipt : null;
  if (receipt?.kind === 'unavailable' && typeof receipt.diagnostic === 'string')
    throw new Error(receipt.diagnostic);
  const outcome = receipt?.kind === 'recorded' && record(receipt.outcome) ? receipt.outcome : null;
  if (outcome?.kind === 'unknown' && typeof outcome.diagnostic === 'string')
    throw new Error(outcome.diagnostic);
  if (outcome?.kind !== 'returned')
    throw new Error(
      `No returned result for settings operation (${outcome?.kind ?? receipt?.kind ?? 'missing receipt'})`,
    );
  const result = outcome.result;
  if (!record(result)) throw new Error('Invalid settings operation result');
  if (result.kind === 'failure' && typeof result.diagnostic === 'string')
    throw new Error(result.diagnostic);
  if (result.kind !== 'success') throw new Error(`Invalid settings result kind: ${result.kind}`);
  return result.value;
}
