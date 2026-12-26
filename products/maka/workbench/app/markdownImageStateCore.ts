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

export type MarkdownImageKind = 'immutable' | 'disk';

export type ImageDimensions = { width: number; height: number };

export type CachedMarkdownImage<TPath = unknown> = {
  kind: MarkdownImageKind;
  uri: string;
  diskPath?: TPath;
  dimensions?: ImageDimensions;
};

export type MarkdownImageSource<TPath = unknown> = {
  kind: MarkdownImageKind;
  uri: string;
  diskPath?: TPath;
};

export type MarkdownImageLoadState<TPath = unknown, TError = string> = {
  source: MarkdownImageSource<TPath> | null;
  dimensions: ImageDimensions | null;
  error: TError | null;
  fromCache: boolean;
  revalidating: boolean;
};

export function createInitialMarkdownImageState<TPath, TError = string>(
  cached: CachedMarkdownImage<TPath> | undefined,
): MarkdownImageLoadState<TPath, TError> {
  if (!cached) {
    return {
      source: null,
      dimensions: null,
      error: null,
      fromCache: false,
      revalidating: false,
    };
  }
  return {
    source: { kind: cached.kind, uri: cached.uri, diskPath: cached.diskPath },
    dimensions: cached.dimensions ?? null,
    error: null,
    fromCache: true,
    revalidating: cached.kind === 'disk',
  };
}

export function onMarkdownImageReadStart<TPath, TError>(
  state: MarkdownImageLoadState<TPath, TError>,
  silent: boolean,
): MarkdownImageLoadState<TPath, TError> {
  if (silent) {
    return { ...state, error: null, revalidating: true };
  }
  return {
    source: null,
    dimensions: null,
    error: null,
    fromCache: false,
    revalidating: true,
  };
}

export function onMarkdownImageElementError<TPath, TError>(
  state: MarkdownImageLoadState<TPath, TError>,
  message: TError,
): {
  state: MarkdownImageLoadState<TPath, TError>;
  retryRead: boolean;
  invalidateCache: boolean;
} {
  if (state.fromCache) {
    if (state.revalidating) {
      // NSH <Image> never retries after onError unless unmounted and remounted;
      // clearing source unmounts the failed node while silent revalidation finishes.
      return {
        state: {
          source: null,
          dimensions: null,
          error: null,
          fromCache: false,
          revalidating: true,
        },
        retryRead: false,
        invalidateCache: true,
      };
    }
    return {
      state: {
        source: null,
        dimensions: null,
        error: null,
        fromCache: false,
        revalidating: false,
      },
      retryRead: true,
      invalidateCache: true,
    };
  }
  return {
    state: {
      ...state,
      dimensions: null,
      error: message,
      revalidating: false,
    },
    retryRead: false,
    invalidateCache: true,
  };
}

export function onMarkdownImageReadSuccess<TPath, TError>(
  state: MarkdownImageLoadState<TPath, TError>,
  next: MarkdownImageSource<TPath>,
  preservedDimensions: ImageDimensions | undefined,
  samePath: (a: TPath | undefined, b: TPath | undefined) => boolean,
  hasActions: boolean,
): {
  state: MarkdownImageLoadState<TPath, TError>;
  replaceSource: boolean;
} {
  const replaceSource =
    state.source === null ||
    state.source.uri !== next.uri ||
    state.source.kind !== next.kind ||
    !samePath(state.source.diskPath, next.diskPath) ||
    (next.kind === 'disk' && !hasActions) ||
    state.error !== null;
  return {
    state: {
      source: replaceSource ? next : state.source,
      dimensions: replaceSource ? (preservedDimensions ?? null) : state.dimensions,
      error: null,
      fromCache: false,
      revalidating: false,
    },
    replaceSource,
  };
}

export function onMarkdownImageReadFailure<TPath, TError>(
  message: TError,
): {
  state: MarkdownImageLoadState<TPath, TError>;
  invalidateCache: boolean;
} {
  return {
    state: {
      source: null,
      dimensions: null,
      error: message,
      fromCache: false,
      revalidating: false,
    },
    invalidateCache: true,
  };
}
