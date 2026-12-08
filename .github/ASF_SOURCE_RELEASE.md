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
GitHub Releases, installers, and npm packages are convenience distributions
built only after the ASF source vote passes.

Source candidates are composed by [`.github/workflows/release-compose.yml`](workflows/release-compose.yml)
and staged, voted on, and published through
[Apache Trusted Releases (ATR)](https://releases.apache.org/projects/maka).

## One-time ATR and signing setup

Before running the first automated ATR composition:

1. Ensure [`.asf.yaml`](../.asf.yaml) has synced the `maka` project metadata
   and policy to ATR (`project.features.atr_sync: true`).
2. Follow [ASF Automated Release Signing](https://infra.apache.org/release-signing.html#automated-release-signing):
   notify `security@apache.org` to approve the workflow (including the
   trusted-hardware verification step below) and open an INFRA Jira ticket to
   provision a 4096-bit RSA automated release signing key for `apache/maka`.
3. Have INFRA configure the signing key secrets in the dedicated GitHub
   `source-release` environment (isolated from convenience binary signing in
   `release`):
   - `GPG_SECRET_KEY`
   - `GPG_PASSPHRASE`
   - `SOURCE_SIGNING_FINGERPRINT` (uppercase primary key fingerprint)
4. Publish only the **public keys**—the automated signing public key and each
   Release Manager's personal `<asf-id>@apache.org` public key used to sign
   Git tags—in `https://dist.apache.org/repos/dist/release/incubator/maka/KEYS`.
5. On ATR, once ATR recognizes the committee's automated signing public key:
   - Enable **Allow uploads from GitHub Actions** at the **committee** level.
   - Configure GitHub Trusted Publishing for repository `apache/maka` and
     workflow `.github/workflows/release-compose.yml`.

## Release procedure

### 1. Freeze the source commit

Ensure root `Cargo.toml` (`[workspace.package].version`), `package.json`,
and `package-lock.json` match the target `X.Y.Z` version on `main` and
that required CI is green. Record the exact commit SHA as `RELEASE_COMMIT`.

### 2. Cut and push a signed RC tag

Sign and push an immutable RC tag pointing to `RELEASE_COMMIT`:

```sh
VERSION="0.3.0"
RC="1"
RELEASE_COMMIT="<40-char-sha>"
RC_TAG="v${VERSION}-incubating-rc.${RC}"

git tag -s "${RC_TAG}" -m "Apache Maka (Incubating) ${VERSION} RC${RC}" "${RELEASE_COMMIT}"
git verify-tag "${RC_TAG}"
git push origin "${RC_TAG}"
```

Pushing `vX.Y.Z-incubating-rc.N` triggers `release-compose.yml`:

1. `compose` builds `apache-maka-<version>-incubating-src.tar.gz` and its
   `.sha512`, runs a deterministic tar payload check, and audits headers,
   provenance, and governance rules in an extracted `.git`-less directory.
2. `verify-archive` extracts the exact composed tarball and verifies
   dependencies, notices, the full Rust/UI build, and the website build.
3. `sign-and-upload` pauses for a reviewer in the `source-release`
   environment, signs the exact verified archive, and uploads `.tar.gz`,
   `.sha512`, and `.asc` to ATR Compose (`project: maka`,
   `version: <version>`).

### 3. Reproduce on trusted hardware and run the two-round Incubator vote on ATR

Open [ATR](https://releases.apache.org/projects/maka) and inspect the composed
revision and automated checks. Because CI automated signing is used, ASF policy
requires independent verification on **trusted personal hardware** (not GitHub
Actions) before calling the vote—CI's `reproduceSourceCandidate` only checks
uncompressed tar payloads and does not satisfy this step:

Match the `Git` and GNU `gzip` versions recorded in the `compose` workflow
summary—macOS Apple `gzip` produces different compressed bytes than GNU `gzip`
for the exact same tar payload (on macOS, run the rebuild in a Linux VM or
container you control with the matching GNU `gzip`). Keep the bit-for-bit
comparison on the signed `.tar.gz` itself rather than falling back to
uncompressed tar bytes:

```sh
(
  set -euo pipefail
  # Precondition: apache-maka-${VERSION}-incubating-src.tar.gz (.asc, .sha512)
  # has been downloaded from ATR into "${VERIFY_DIR}/atr".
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

Do not start the vote or publish if any assertion above fails or the downloaded
`.tar.gz` bytes differ from the local rebuild. Record the printed SHA-512 in
the vote record.

Then run both Incubator vote rounds on ATR (each round is tallied independently;
votes from round 1 do not carry over to round 2, so members of both PPMC and
IPMC vote in each round):

1. Start the PPMC vote to `dev@maka.apache.org` (minimum 72 hours, at least
   three binding `+1` PPMC votes, and more `+1` than `-1`).
2. Resolve the PPMC vote as `Passed` in ATR. ATR sends the result and starts
   the second-round IPMC vote on `general@incubator.apache.org` (minimum 72
   hours, at least three binding `+1` IPMC votes; confirm the round-1 thread
   link from `{{FIRST_ROUND_THREAD}}` is present).
3. Resolve the IPMC vote as `Passed` in ATR, then publish the exact voted
   revision in ATR Finish to `dist/release/incubator/maka/<version>-incubating/`.

### 4. Post-vote tag, convenience binaries, website, and announcement

Once the voted source archive is live on `downloads.apache.org/incubator/maka/`:

1. Push the immutable final tag pointing to the exact voted commit:

```sh
git tag -s "v${VERSION}-incubating" -m "Apache Maka (Incubating) ${VERSION}" "${RELEASE_COMMIT}"
git push origin "v${VERSION}-incubating"
```

2. Optionally dispatch [`.github/workflows/release.yml`](workflows/release.yml)
   on that tag (`gh workflow run release.yml --ref v<version>-incubating`) to
   publish convenience binaries, the signed `latest.json` updater manifest,
   and `@latest` npm packages.
3. Update the version and release date in
   [`website/src/components/Downloads.astro`](../website/src/components/Downloads.astro)
   (and root `README.md` / `README.zh-CN.md`) and publish the website.
4. Send the `[ANNOUNCE]` email via ATR Finish and archive superseded releases
   from `dist/release/incubator/maka/` (older releases remain on
   `archive.apache.org`).

## Local composition, signing, and verification

You can also run the same deterministic archiver and verifier locally:

```sh
just source <version> <commit>
node scripts/asf-source-release.mjs verify --artifact <archive.tar.gz>
node scripts/asf-source-release.mjs sign --artifact <archive.tar.gz> --key <fingerprint> --revision <commit>
node scripts/asf-source-release.mjs verify --artifact <archive.tar.gz> --keys <KEYS>
```

`sign` reproduces the archive from the named commit before creating `.asc`.
