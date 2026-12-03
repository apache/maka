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

function bytesToBase64(bytes) {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function base64ToBytes(b64) {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export async function createHost(player) {
  const blobUrls = new Set();
  const onHashChange = () => {
    player.hostEvent('hashChanged', { hash: location.hash || '' });
  };
  const onOnline = () => {
    player.hostEvent('networkOnline', { at: Date.now() });
  };
  const onVisibility = () => {
    if (document.visibilityState === 'visible') {
      player.hostEvent('foreground', { visible: true });
    }
  };
  window.addEventListener('hashchange', onHashChange);
  window.addEventListener('online', onOnline);
  document.addEventListener('visibilitychange', onVisibility);

  return {
    async call(name, args) {
      switch (name) {
        case 'pickFiles': {
          return await new Promise((resolve) => {
            const input = document.createElement('input');
            input.type = 'file';
            input.multiple = args?.multiple !== false;
            input.accept = typeof args?.accept === 'string' ? args.accept : 'image/*,*/*';
            input.style.position = 'fixed';
            input.style.left = '-9999px';
            document.body.appendChild(input);
            const done = async () => {
              const files = [];
              for (const file of Array.from(input.files || [])) {
                const buf = new Uint8Array(await file.arrayBuffer());
                files.push({
                  name: file.name,
                  mimeType: file.type || 'application/octet-stream',
                  bytes: buf.byteLength,
                  dataBase64: bytesToBase64(buf),
                });
              }
              input.remove();
              resolve(files);
            };
            input.addEventListener('change', () => void done(), { once: true });
            input.addEventListener(
              'cancel',
              () => {
                input.remove();
                resolve([]);
              },
              { once: true },
            );
            input.click();
          });
        }
        case 'openBrowser': {
          const url = String(args?.url || '');
          if (/^https?:\/\//i.test(url)) {
            window.open(url, '_blank', 'noopener,noreferrer');
          }
          return true;
        }
        case 'storageGet': {
          const store = args?.session ? sessionStorage : localStorage;
          try {
            return store.getItem(String(args?.key || ''));
          } catch {
            return null;
          }
        }
        case 'storageSet': {
          const store = args?.session ? sessionStorage : localStorage;
          try {
            store.setItem(String(args?.key || ''), String(args?.value ?? ''));
            return true;
          } catch {
            return false;
          }
        }
        case 'storageRemove': {
          const store = args?.session ? sessionStorage : localStorage;
          try {
            store.removeItem(String(args?.key || ''));
            return true;
          } catch {
            return false;
          }
        }
        case 'copyText': {
          const text = String(args?.text ?? '');
          try {
            if (navigator.clipboard?.writeText) {
              await navigator.clipboard.writeText(text);
              return true;
            }
          } catch {
            return false;
          }
          return false;
        }
        case 'serverOrigin':
          return location.origin;
        case 'systemLocale':
          return navigator.language || 'en';
        case 'hashGet':
          return location.hash || '';
        case 'hashSet': {
          const next = String(args?.hash ?? '');
          if (location.hash !== next) location.hash = next;
          return true;
        }
        case 'hashReplace': {
          const next = String(args?.hash ?? '');
          const cleanUrl = location.pathname + location.search + next;
          if (typeof history?.replaceState === 'function') {
            history.replaceState(null, '', cleanUrl);
          } else if (location.hash !== next) {
            location.hash = next;
          }
          return true;
        }
        case 'createBlobUrl': {
          const bytes = base64ToBytes(String(args?.dataBase64 || ''));
          const url = URL.createObjectURL(
            new Blob([bytes], { type: String(args?.mimeType || 'application/octet-stream') }),
          );
          blobUrls.add(url);
          return url;
        }
        case 'revokeBlobUrl': {
          const url = String(args?.url || '');
          if (blobUrls.delete(url)) URL.revokeObjectURL(url);
          return true;
        }
        default:
          throw new Error(`unknown web host method: ${name}`);
      }
    },
    post() {},
    dispose() {
      window.removeEventListener('hashchange', onHashChange);
      window.removeEventListener('online', onOnline);
      document.removeEventListener('visibilitychange', onVisibility);
      for (const url of blobUrls) URL.revokeObjectURL(url);
      blobUrls.clear();
    },
  };
}
