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

function isPosixAbsolutePath(path: string): boolean {
  return path.startsWith('/');
}

/**
 * Split a POSIX or Windows path into non-empty path segments.
 * POSIX absolute paths (`/...`) only split on `/` so literal backslashes in
 * Unix directory names (such as `reports\draft`) stay intact.
 */
export function splitPathSegments(path: string): string[] {
  return path.split(isPosixAbsolutePath(path) ? /\/+/ : /[\\/]+/).filter(Boolean);
}

/** Return the final path segment for POSIX, Windows drive, or UNC paths. */
export function pathBasename(path: string): string {
  const posix = isPosixAbsolutePath(path);
  const trimmed = path.replace(posix ? /\/+$/ : /[\\/]+$/, '');
  if (!trimmed) return path;
  const idx = posix
    ? trimmed.lastIndexOf('/')
    : Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return idx >= 0 && idx < trimmed.length - 1 ? trimmed.slice(idx + 1) : trimmed;
}
