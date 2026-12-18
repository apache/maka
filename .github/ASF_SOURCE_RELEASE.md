<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# ASF source release

The official Apache Software Foundation release of Apache Maka (Incubating) is
the signed source archive (`apache-maka-<version>-incubating-src.tar.gz`).
GitHub Releases, installers, and npm packages are convenience artifacts built
only after the ASF source vote passes.

Source candidates are composed by [`.github/workflows/release-compose.yml`](workflows/release-compose.yml)
and managed through [Apache Trusted Releases (ATR)](https://releases.apache.org/projects/maka).

## One-time setup

1. Sync [`.asf.yaml`](../.asf.yaml) (`project.features.atr_sync: true`) to ATR.
2. Per [ASF Automated Release Signing](https://infra.apache.org/release-signing.html#automated-release-signing),
   notify `security@apache.org` to approve the workflow and open an INFRA Jira
   ticket for a 4096-bit RSA automated release signing key injected into the
   `source-release` GitHub environment (`GPG_SECRET_KEY`, `GPG_PASSPHRASE`,
   `SOURCE_SIGNING_FINGERPRINT`).
3. Publish only **public keys** (the automated signing public key and each RM's
   `<asf-id>@apache.org` tag-signing key) in
   `https://dist.apache.org/repos/dist/release/incubator/maka/KEYS`.
4. In ATR, enable **Allow uploads from GitHub Actions** at the **committee**
   level and configure Trusted Publishing for `apache/maka` and
   `.github/workflows/release-compose.yml`.

## Release steps

### 1. Cut and push a signed RC tag

Confirm root `Cargo.toml` (`[workspace.package].version`), `package.json`,
and `package-lock.json` match `X.Y.Z` on `main` with green CI, then sign
and push the RC tag at that exact commit (`RELEASE_COMMIT`):

```sh
VERSION="0.3.0"
RC="1"
RELEASE_COMMIT="<40-char-sha>"
RC_TAG="v${VERSION}-incubating-rc.${RC}"

git tag -s "${RC_TAG}" -m "Apache Maka (Incubating) ${VERSION} RC${RC}" "${RELEASE_COMMIT}"
git verify-tag "${RC_TAG}"
git push origin "${RC_TAG}"
```

`release-compose.yml` creates and audits the source archive (`compose`),
verifies dependencies, notices, build, and website from the extracted archive
(`verify-archive`), and—after `source-release` environment approval—signs and
uploads `.tar.gz`, `.sha512`, and `.asc` to ATR Compose (`sign-and-upload`).

### 2. Verify on trusted hardware and vote on ATR

Before calling a vote, download the staged files from ATR to a machine you
control, verify the signature/checksum, and rebuild the `.tar.gz` from the
signed RC tag commit using the matching `Git` and GNU `gzip` versions logged
in the `compose` summary (macOS Apple `gzip` produces different compressed
bytes than GNU `gzip`; use matching GNU `gzip` or a Linux container):

```sh
(
  set -euo pipefail
  ARCHIVE="apache-maka-${VERSION}-incubating-src.tar.gz"
  node scripts/asf-source-release.mjs verify \
    --artifact "${VERIFY_DIR}/atr/${ARCHIVE}" \
    --keys /path/to/KEYS
  git verify-tag "${RC_TAG}"
  test "$(git rev-parse "${RC_TAG}^{commit}")" = "${RELEASE_COMMIT}"
  node scripts/asf-source-release.mjs create \
    --version "${VERSION}" \
    --revision "${RELEASE_COMMIT}" \
    --output "${VERIFY_DIR}/local"
  cmp "${VERIFY_DIR}/atr/${ARCHIVE}" "${VERIFY_DIR}/local/${ARCHIVE}"
  shasum -a 512 "${VERIFY_DIR}/atr/${ARCHIVE}"
)
```

Run both Incubator vote rounds on ATR (minimum 72 hours and at least three
binding `+1` votes per round; round-1 votes do not carry over to round 2):

1. Start the PPMC vote to `dev@maka.apache.org`, then resolve it as `Passed`.
2. ATR starts the IPMC vote on `general@incubator.apache.org` with
   `{{FIRST_ROUND_THREAD}}`; resolve it as `Passed` once binding IPMC votes
   pass.
3. Publish the voted revision in ATR Finish to
   `dist/release/incubator/maka/<version>-incubating/`.

### 3. Final tag, convenience binaries, website, and announcement

Once the source archive is live on `downloads.apache.org/incubator/maka/`:

```sh
git tag -s "v${VERSION}-incubating" -m "Apache Maka (Incubating) ${VERSION}" "${RELEASE_COMMIT}"
git push origin "v${VERSION}-incubating"
```

- Optionally dispatch [`.github/workflows/release.yml`](workflows/release.yml)
  on `v<version>-incubating` (`gh workflow run release.yml --ref v<version>-incubating`)
  for convenience binaries, signed `latest.json`, and `@latest` npm packages.
- Update [`website/src/components/Downloads.astro`](../website/src/components/Downloads.astro)
  (and root `README.md` / `README.zh-CN.md`) and publish the site.
- Send `[ANNOUNCE]` via ATR Finish and archive superseded releases from
  `dist/release/incubator/maka/`.

## Local fallback

```sh
just source <version> <commit>
node scripts/asf-source-release.mjs verify --artifact <archive.tar.gz>
node scripts/asf-source-release.mjs sign --artifact <archive.tar.gz> --key <fingerprint> --revision <commit>
node scripts/asf-source-release.mjs verify --artifact <archive.tar.gz> --keys <KEYS>
```
