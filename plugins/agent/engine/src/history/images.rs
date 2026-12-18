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

use maka_agent_facts::language::Language;

pub(crate) fn no_vision(language: Language) -> &'static str {
    maka_agent_facts::i18n::history::no_vision(language)
}

pub(crate) fn unsupported_media_notice(
    language: Language,
    mime: &str,
    label: Option<&str>,
    bytes: Option<u64>,
    resource_ref: Option<&str>,
    video_view_available: bool,
) -> String {
    if mime.starts_with("image/") {
        return no_vision(language).to_owned();
    }
    let kind = if mime.starts_with("audio/") {
        "audio"
    } else if mime.starts_with("video/") {
        "video"
    } else if mime == "application/pdf" {
        "PDF"
    } else {
        "media"
    };
    let mut parts = vec![format!(
        "Current model does not accept native {kind} input ({mime})."
    )];
    if let Some(name) = label.filter(|s| !s.is_empty()) {
        parts.push(format!("File: {name}."));
    }
    if let Some(size) = bytes {
        parts.push(format!("Size: {size} bytes."));
    }
    if let Some(uri) = resource_ref {
        parts.push(format!("Reference: {uri}."));
        if video_view_available && mime.starts_with("video/") {
            parts.push(
                "Use VideoView with this reference to inspect timestamped frames and audio.".into(),
            );
        } else if matches!(kind, "audio" | "PDF" | "video") {
            parts.push(format!(
                "You can forward this reference to a model or worker session that supports {kind} input."
            ));
        }
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_media_notice_gives_actionable_routing_hints() {
        let with_video_view = unsupported_media_notice(
            Language::EN,
            "video/mp4",
            Some("demo.mp4"),
            Some(1024),
            Some("maka://session/s1/attachments/a1"),
            true,
        );
        assert!(
            with_video_view.contains("Use VideoView"),
            "{with_video_view}"
        );
        assert!(with_video_view.contains("maka://session/s1/attachments/a1"));

        let without_video_view = unsupported_media_notice(
            Language::EN,
            "video/mp4",
            Some("demo.mp4"),
            Some(1024),
            Some("maka://session/s1/attachments/a1"),
            false,
        );
        assert!(!without_video_view.contains("Use VideoView"));
        assert!(
            without_video_view.contains("forward this reference"),
            "{without_video_view}"
        );

        let audio = unsupported_media_notice(
            Language::EN,
            "audio/ogg",
            Some("voice.ogg"),
            Some(512),
            Some("attachment:a2"),
            true,
        );
        assert!(audio.contains("supports audio input"), "{audio}");

        let pdf = unsupported_media_notice(
            Language::EN,
            "application/pdf",
            Some("spec.pdf"),
            Some(2048),
            Some("attachment:a3"),
            true,
        );
        assert!(pdf.contains("supports PDF input"), "{pdf}");
    }
}
