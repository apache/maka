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

type EndpointDescriptor = { configurationSchema: unknown; configurationDefaults: unknown };

/** The versioned example base a custom endpoint advertises, if any. */
export function endpointExample(descriptor: EndpointDescriptor): string | undefined {
  const schema = descriptor.configurationSchema as {
    properties?: { baseUrl?: { examples?: unknown[] } };
  } | null;
  const example = schema?.properties?.baseUrl?.examples?.[0];
  return typeof example === 'string' && example.trim() ? example : undefined;
}

export function baseUrlPlaceholder(descriptor: EndpointDescriptor): string {
  const defaults = descriptor.configurationDefaults as Record<string, unknown> | null;
  if (typeof defaults?.baseUrl === 'string' && defaults.baseUrl.trim()) return defaults.baseUrl;
  return endpointExample(descriptor) ?? 'https://…';
}

const apiPath = (value: string) => {
  try {
    const url = new URL(value.trim());
    return /^https?:$/.test(url.protocol) ? url.pathname.replace(/\/+$/, '') : undefined;
  } catch {
    return undefined;
  }
};

/**
 * The example to show when a bare host root is entered where the provider's
 * example is a `/v1` base. The entered value is never rewritten: some
 * services do serve their API at the root.
 */
export function bareRootExample(descriptor: EndpointDescriptor, value: string): string | undefined {
  const example = endpointExample(descriptor);
  return example && apiPath(example) === '/v1' && apiPath(value) === '' ? example : undefined;
}
