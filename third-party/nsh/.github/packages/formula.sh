#!/usr/bin/env bash
# Generate the Homebrew formula for a published stable release into formula/
# (nsh.rb, release.json, sums/) and verify both release archives against their
# checksum sidecars. Usage: formula.sh [tag]; no tag means the latest release.
# Needs GH_TOKEN and GITHUB_REPOSITORY (both set in GitHub Actions).
set -euo pipefail

root=$(pwd)
mkdir -p formula/sums
args=()
if [[ -n "${1:-}" ]]; then args+=("$1"); fi
gh release view ${args[@]+"${args[@]}"} -R "$GITHUB_REPOSITORY" \
  --json tagName,isDraft,isPrerelease > formula/release.json
tag=$(jq -r .tagName formula/release.json)
gh release download "$tag" -R "$GITHUB_REPOSITORY" -D formula/sums \
  -p nsh-macos-arm64.tar.gz.sha256 -p nsh-linux-x86_64.tar.gz.sha256
python3 .github/packages/homebrew.py --release formula/release.json \
  --sums formula/sums --repository "$GITHUB_REPOSITORY" --output formula/nsh.rb

assets=$(mktemp -d)
gh release download "$tag" -R "$GITHUB_REPOSITORY" -D "$assets" \
  -p nsh-macos-arm64.tar.gz -p nsh-linux-x86_64.tar.gz
cd "$assets"
shasum -a 256 -c "$root/formula/sums/nsh-macos-arm64.tar.gz.sha256"
shasum -a 256 -c "$root/formula/sums/nsh-linux-x86_64.tar.gz.sha256"
rm -rf "$assets"
