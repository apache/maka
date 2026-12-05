#!/bin/sh
# Licensed to the Apache Software Foundation (ASF) under one
# or more contributor license agreements.  See the NOTICE file
# distributed with this work for additional information
# regarding copyright ownership.  The ASF licenses this file
# to you under the Apache License, Version 2.0 (the
# "License"); you may not use this file except in compliance
# with the License.  You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing,
# software distributed under the License is distributed on an
# "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
# KIND, either express or implied.  See the License for the
# specific language governing permissions and limitations
# under the License.

set -eu
cd "$(dirname "$0")"
probe_dir=$(mktemp -d)
# An isolated executable name also isolates AppKit's status item defaults.
probe_name="maka-menu-probe-$(uuidgen)"
cleanup() {
    defaults delete "$probe_name" >/dev/null 2>&1 || true
    rm -f "$HOME/Library/Preferences/$probe_name.plist"
    rm -rf "$probe_dir"
}
trap cleanup EXIT
xcrun clang -fobjc-arc -framework AppKit -framework IOKit \
    -framework ApplicationServices -framework ScreenCaptureKit \
    menu_bar_probe.m -o "$probe_dir/$probe_name"
"$probe_dir/$probe_name"
