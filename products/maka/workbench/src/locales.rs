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

include!(concat!(env!("OUT_DIR"), "/locales.rs"));

fn decode(frame: &[u8]) -> String {
    String::from_utf8(zstd::decode_all(frame).expect("bundled workbench locale frame"))
        .expect("bundled workbench locale JSON")
}

pub(crate) fn read(locale: &str) -> Option<String> {
    frame(locale).map(decode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_non_english_locales_decode_to_valid_json() {
        assert!(!NON_ENGLISH_TAGS.is_empty());
        for &tag in NON_ENGLISH_TAGS {
            let raw = read(tag).expect(tag);
            let parsed: serde_json::Value = serde_json::from_str(&raw).expect(tag);
            assert!(parsed.is_object(), "{tag} must be a JSON object");
        }
        assert!(read("en").is_none());
        assert!(read("unknown").is_none());
    }
}
