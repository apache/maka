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

// Messages has no audio content type. Chat Completions supports WAV/MP3.
// Preserve an explicit observation instead of dropping media or fabricating bytes.
pub(super) fn audio_fallback(
    messages: &mut [crate::prompt::Message],
    language: maka_agent_facts::language::Language,
    anthropic: bool,
) {
    use crate::prompt::{ContentPart, FileData, Message, ToolOutput};
    use maka_agent_facts::language::Language;
    fn project(parts: &mut [ContentPart], language: Language, anthropic: bool) {
        for part in parts {
            if let ContentPart::File {
                media_type, data, ..
            } = part
            {
                let is_audio = media_type.starts_with("audio/");
                let is_video = media_type.starts_with("video/");
                let unsupported = (is_audio
                    && (anthropic
                        || !matches!(
                            media_type.as_str(),
                            "audio/wav" | "audio/mpeg" | "audio/mp3"
                        )))
                    || (is_video && anthropic);
                if unsupported {
                    let length = match data {
                        FileData::Data(d) => d.len().to_string(),
                        FileData::Source(s) => s.bytes().to_string(),
                    };
                    *part = ContentPart::text(maka_agent_facts::i18n::wire::unsupported_audio(
                        language, &length, media_type,
                    ));
                }
            }
        }
    }
    for message in messages {
        match message {
            Message::User { content, .. } => project(content, language, anthropic),
            Message::Tool { content, .. } => {
                for result in content {
                    if let ToolOutput::Content(parts) = &mut result.output {
                        project(parts, language, anthropic);
                    }
                }
            }
            _ => {}
        }
    }
}
