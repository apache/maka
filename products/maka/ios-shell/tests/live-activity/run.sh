#!/bin/bash
# Licensed to the Apache Software Foundation (ASF) under one
# or more contributor license agreements. See the NOTICE file
# distributed with this work for additional information
# regarding copyright ownership. The ASF licenses this file
# to you under the Apache License, Version 2.0 (the
# "License"); you may not use this file except in compliance
# with the License. You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing,
# software distributed under the License is distributed on an
# "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
# KIND, either express or implied. See the License for the
# specific language governing permissions and limitations
# under the License.
set -euo pipefail

if [[ $# != 1 && $# != 2 ]]; then
  echo "usage: $0 BOOTED_SIMULATOR_UDID [--scenario|--no-extension]" >&2
  exit 2
fi
udid=$1
mode=${2:-}
if [[ -n "$mode" && "$mode" != --scenario && "$mode" != --no-extension ]]; then
  echo "unknown mode: $mode" >&2
  exit 2
fi
cd "$(dirname "$0")"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/maka-live-demo.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
app="$tmp/MakaLiveDemo.app"
extension="$app/PlugIns/MakaLiveWidget.appex"
mkdir -p "$extension"
cat > "$app/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>org.apache.maka.live-demo</string>
<key>CFBundleName</key><string>Maka Live Demo</string>
<key>CFBundleExecutable</key><string>MakaLiveDemo</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>MinimumOSVersion</key><string>16.1</string>
<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
<key>UILaunchScreen</key><dict/>
<key>NSSupportsLiveActivities</key><true/>
<key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>maka-live-demo</string></array></dict></array>
</dict></plist>
PLIST
cat > "$extension/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>org.apache.maka.live-demo.widget</string>
<key>CFBundleName</key><string>Maka Live Widget</string>
<key>CFBundleExecutable</key><string>MakaLiveWidget</string>
<key>CFBundlePackageType</key><string>XPC!</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>MinimumOSVersion</key><string>16.1</string>
<key>NSExtension</key><dict><key>NSExtensionPointIdentifier</key><string>com.apple.widgetkit-extension</string></dict>
</dict></plist>
PLIST
sdk=$(xcrun --sdk iphonesimulator --show-sdk-path)
target=arm64-apple-ios16.1-simulator
native=../../live-activity
node ../../../../../scripts/rust/activity-presets.mjs "$extension"
for locale in en zh-Hans zh-Hant; do cp -R "$native/$locale.lproj" "$extension/"; done
xcrun --sdk iphonesimulator swiftc -sdk "$sdk" -target "$target" -module-name MakaLiveActivity \
  -parse-as-library -application-extension -Xlinker -e -Xlinker _NSExtensionMain \
  "$native/Activity.swift" "$native/Widget.swift" -o "$extension/MakaLiveWidget"
case "$mode" in
  --scenario) entry=ManagerScenario.swift ;;
  --no-extension) entry=NoExtensionScenario.swift ;;
  *) entry=App.swift ;;
esac
xcrun --sdk iphonesimulator swiftc -sdk "$sdk" -target "$target" -module-name MakaLiveActivity \
  -parse-as-library "$native/Activity.swift" "$native/Manager.swift" "$entry" -o "$app/MakaLiveDemo"
if [[ "$mode" == --no-extension ]]; then
  rm -rf "$extension"
else
  codesign --force --sign - "$extension"
  codesign --verify --strict "$extension"
fi
codesign --force --sign - "$app"
codesign --verify --strict "$app"
xcrun simctl install "$udid" "$app"
if [[ "$mode" == --scenario || "$mode" == --no-extension ]]; then
  output=$(xcrun simctl launch --console --terminate-running-process "$udid" org.apache.maka.live-demo --scenario 2>&1)
  printf '%s\n' "$output"
  if [[ "$mode" == --scenario ]]; then
    grep -F 'MANAGER SCENARIO: passed' <<< "$output" >/dev/null
  else
    grep -F 'MISSING EXTENSION: passed' <<< "$output" >/dev/null
  fi
else
  xcrun simctl launch --terminate-running-process "$udid" org.apache.maka.live-demo
fi
