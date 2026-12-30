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

//! Pure-Rust Qwen2 byte-level BPE tokenizer loaded from official `vocab.json` + `merges.txt`.
//!
//! Avoids C/C++ tokenizer dependencies (`tokenizers` / `onig_sys` / `esaxx-rs`) so
//! cross-platform builds remain 100% pure Rust and ASF Category A compliant.

use crate::dictation::streaming::VoiceError;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub(crate) const ENDOFTEXT_TOKEN_ID: u32 = 151_643;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) const IM_START_TOKEN_ID: u32 = 151_644;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) const IM_END_TOKEN_ID: u32 = 151_645;
pub(crate) const ASR_TEXT_SEP_TOKEN_ID: u32 = 151_704;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) const TOK_SYSTEM: u32 = 8_948;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) const TOK_NEWLINE: u32 = 198;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) const TOK_USER: u32 = 872;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) const TOK_ASSISTANT: u32 = 77_091;

/// First special/added token ID in Qwen3-ASR's vocabulary (`vocab.json` covers `0..151643`).
const FIRST_SPECIAL_TOKEN_ID: u32 = ENDOFTEXT_TOKEN_ID;

/// Pure-Rust byte-level BPE tokenizer for Qwen3-ASR.
#[derive(Clone, Debug)]
pub struct Qwen3Tokenizer {
    token_to_id: HashMap<String, u32>,
    id_to_bytes: Vec<Option<Vec<u8>>>,
    merge_ranks: HashMap<(String, String), usize>,
    byte_to_char: [char; 256],
}

impl Qwen3Tokenizer {
    /// Load tokenizer from official `vocab.json` and `merges.txt`.
    pub fn from_files(vocab_path: &Path, merges_path: &Path) -> Result<Self, VoiceError> {
        let vocab_text = fs::read_to_string(vocab_path).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed to read Qwen3-ASR vocab '{}': {err}",
                vocab_path.display()
            ))
        })?;
        let merges_text = fs::read_to_string(merges_path).map_err(|err| {
            VoiceError::Backend(format!(
                "Failed to read Qwen3-ASR merges '{}': {err}",
                merges_path.display()
            ))
        })?;
        Self::from_str(&vocab_text, &merges_text)
    }

    /// Parse tokenizer from `vocab.json` and `merges.txt` contents.
    pub fn from_str(vocab_json: &str, merges_txt: &str) -> Result<Self, VoiceError> {
        let token_to_id: HashMap<String, u32> = serde_json::from_str(vocab_json)
            .map_err(|err| VoiceError::Backend(format!("Invalid Qwen3-ASR vocab.json: {err}")))?;
        if token_to_id.is_empty() {
            return Err(VoiceError::Backend("Qwen3-ASR vocab.json is empty".into()));
        }

        let (byte_to_char, char_to_byte) = gpt2_byte_unicode_tables();
        let max_id = token_to_id.values().copied().max().unwrap_or(0) as usize;
        let mut id_to_bytes: Vec<Option<Vec<u8>>> = vec![None; max_id.saturating_add(1)];

        for (piece, &id) in &token_to_id {
            let mut bytes = Vec::with_capacity(piece.len());
            let mut valid = true;
            for ch in piece.chars() {
                if let Some(&b) = char_to_byte.get(&ch) {
                    bytes.push(b);
                } else {
                    valid = false;
                    break;
                }
            }
            if valid && (id as usize) < id_to_bytes.len() {
                id_to_bytes[id as usize] = Some(bytes);
            }
        }

        let mut merge_ranks = HashMap::new();
        for (idx, line) in merges_txt.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((left, right)) = trimmed.split_once(' ') {
                merge_ranks.insert((left.to_owned(), right.to_owned()), idx);
            }
        }

        Ok(Self {
            token_to_id,
            id_to_bytes,
            merge_ranks,
            byte_to_char,
        })
    }

    /// Decode token IDs to UTF-8 text.
    ///
    /// When `skip_special` is true, special tokens (`>= 151643`) are omitted.
    pub fn decode(&self, token_ids: &[u32], skip_special: bool) -> String {
        let mut bytes = Vec::with_capacity(token_ids.len() * 3);
        for &id in token_ids {
            if id >= FIRST_SPECIAL_TOKEN_ID {
                if !skip_special && id == ASR_TEXT_SEP_TOKEN_ID {
                    bytes.extend_from_slice(b"<asr_text>");
                }
                continue;
            }
            if let Some(Some(piece)) = self.id_to_bytes.get(id as usize) {
                bytes.extend_from_slice(piece);
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Encode short prompt text (such as `"language Chinese"`) into Qwen2 BPE token IDs.
    pub fn encode(&self, text: &str) -> Result<Vec<u32>, VoiceError> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for chunk in split_prompt_chunks(text) {
            let mapped: Vec<String> = chunk
                .as_bytes()
                .iter()
                .map(|&b| self.byte_to_char[b as usize].to_string())
                .collect();
            let merged = self.bpe_merge(mapped);
            for piece in merged {
                let id = self.token_to_id.get(&piece).copied().ok_or_else(|| {
                    VoiceError::Backend(format!("Qwen3-ASR tokenizer missing BPE piece '{piece}'"))
                })?;
                ids.push(id);
            }
        }
        Ok(ids)
    }

    fn bpe_merge(&self, mut symbols: Vec<String>) -> Vec<String> {
        if symbols.len() <= 1 {
            return symbols;
        }
        loop {
            let mut best_rank = usize::MAX;
            let mut best_pair: Option<(String, String)> = None;
            for pair in symbols.windows(2) {
                let key = (pair[0].clone(), pair[1].clone());
                if let Some(&rank) = self.merge_ranks.get(&key)
                    && rank < best_rank
                {
                    best_rank = rank;
                    best_pair = Some(key);
                }
            }
            let Some((left, right)) = best_pair else {
                break;
            };
            let mut next = Vec::with_capacity(symbols.len());
            let mut i = 0;
            while i < symbols.len() {
                if i + 1 < symbols.len() && symbols[i] == left && symbols[i + 1] == right {
                    let mut combined = String::with_capacity(left.len() + right.len());
                    combined.push_str(&left);
                    combined.push_str(&right);
                    next.push(combined);
                    i += 2;
                } else {
                    next.push(symbols[i].clone());
                    i += 1;
                }
            }
            symbols = next;
            if symbols.len() <= 1 {
                break;
            }
        }
        symbols
    }

    /// Parse Qwen3-ASR's `language <Name><asr_text><transcript>` token sequence.
    pub fn parse_transcript(
        &self,
        token_ids: &[u32],
        forced_language: Option<&str>,
    ) -> (String, String) {
        if let Some(forced) = forced_language {
            let text_ids: Vec<u32> = token_ids
                .iter()
                .copied()
                .filter(|&id| id != ASR_TEXT_SEP_TOKEN_ID)
                .collect();
            let text = self.decode(&text_ids, true).trim().to_owned();
            return (forced.to_owned(), text);
        }

        if let Some(sep_pos) = token_ids.iter().position(|&id| id == ASR_TEXT_SEP_TOKEN_ID) {
            let lang_raw = self.decode(&token_ids[..sep_pos], true);
            let lang = lang_raw
                .trim()
                .strip_prefix("language ")
                .unwrap_or(lang_raw.trim())
                .trim()
                .to_owned();
            let text = self
                .decode(&token_ids[sep_pos + 1..], true)
                .trim()
                .to_owned();
            return (lang, text);
        }

        let raw = self.decode(token_ids, true);
        if let Some(idx) = raw.find("<asr_text>") {
            let lang_part = raw[..idx].trim();
            let lang = lang_part
                .strip_prefix("language ")
                .unwrap_or(lang_part)
                .trim()
                .to_owned();
            let text = raw[idx + "<asr_text>".len()..].trim().to_owned();
            return (lang, text);
        }

        (String::new(), raw.trim().to_owned())
    }
}

/// Split short ASCII/UTF-8 prompt text along GPT-2/Qwen2 word boundaries (leading space
/// attaches to the following word so `"language Chinese"` splits into `["language", " Chinese"]`).
fn split_prompt_chunks(text: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if i > start && bytes[i] == b' ' {
            chunks.push(&text[start..i]);
            start = i;
        }
        i += 1;
    }
    if start < bytes.len() {
        chunks.push(&text[start..]);
    }
    chunks
}

/// Standard GPT-2 / Qwen2 `bytes_to_unicode` bijection (256 entries).
fn gpt2_byte_unicode_tables() -> ([char; 256], HashMap<char, u8>) {
    let mut bs: Vec<u8> = Vec::with_capacity(256);
    bs.extend(b'!'..=b'~');
    bs.extend(0xA1u8..=0xACu8);
    bs.extend(0xAEu8..=0xFFu8);

    let mut cs: Vec<u32> = bs.iter().map(|&b| u32::from(b)).collect();
    let mut n: u32 = 0;
    for b in 0u8..=255u8 {
        if !bs.contains(&b) {
            bs.push(b);
            cs.push(256 + n);
            n += 1;
        }
    }

    let mut byte_to_char = ['\0'; 256];
    let mut char_to_byte = HashMap::with_capacity(256);
    for (b, c) in bs.into_iter().zip(cs) {
        let ch = char::from_u32(c).expect("GPT-2 byte-to-unicode table contains valid Unicode");
        byte_to_char[b as usize] = ch;
        char_to_byte.insert(ch, b);
    }
    (byte_to_char, char_to_byte)
}

/// Normalize a user-provided language hint (ISO code or language name) into Qwen3-ASR's
/// canonical prompt language name (e.g. `"zh"` / `"zh-CN"` -> `"Chinese"`, `"en"` -> `"English"`).
pub fn normalize_qwen3_language_hint(hint: &str) -> Option<String> {
    let trimmed = hint.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    let normalized = trimmed.to_ascii_lowercase().replace('_', "-");
    let base = normalized.split('-').next().unwrap_or(&normalized);

    let mapped = match normalized.as_str() {
        "zh-hk" | "zh-yue" | "yue" | "cantonese" => Some("Cantonese"),
        _ => match base {
            "zh" | "cmn" | "chinese" | "mandarin" => Some("Chinese"),
            "en" | "english" => Some("English"),
            "ja" | "jp" | "jpn" | "japanese" => Some("Japanese"),
            "ko" | "kr" | "kor" | "korean" => Some("Korean"),
            "fr" | "fra" | "fre" | "french" => Some("French"),
            "de" | "deu" | "ger" | "german" => Some("German"),
            "es" | "spa" | "spanish" => Some("Spanish"),
            "ru" | "rus" | "russian" => Some("Russian"),
            "pt" | "por" | "portuguese" => Some("Portuguese"),
            "it" | "ita" | "italian" => Some("Italian"),
            "ar" | "ara" | "arabic" => Some("Arabic"),
            "hi" | "hin" | "hindi" => Some("Hindi"),
            "th" | "tha" | "thai" => Some("Thai"),
            "vi" | "vie" | "vietnamese" => Some("Vietnamese"),
            "id" | "ind" | "indonesian" => Some("Indonesian"),
            "tr" | "tur" | "turkish" => Some("Turkish"),
            "nl" | "nld" | "dut" | "dutch" => Some("Dutch"),
            "pl" | "pol" | "polish" => Some("Polish"),
            "sv" | "swe" | "swedish" => Some("Swedish"),
            "ms" | "msa" | "may" | "malay" => Some("Malay"),
            "da" | "dan" | "danish" => Some("Danish"),
            "fi" | "fin" | "finnish" => Some("Finnish"),
            "cs" | "ces" | "cze" | "czech" => Some("Czech"),
            "fil" | "tl" | "tgl" | "filipino" | "tagalog" => Some("Filipino"),
            "fa" | "fas" | "per" | "persian" | "farsi" => Some("Persian"),
            "el" | "ell" | "gre" | "greek" => Some("Greek"),
            "ro" | "ron" | "rum" | "romanian" => Some("Romanian"),
            "hu" | "hun" | "hungarian" => Some("Hungarian"),
            "mk" | "mkd" | "mac" | "macedonian" => Some("Macedonian"),
            _ => None,
        },
    };

    mapped.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::normalize_qwen3_language_hint;

    #[test]
    fn normalize_qwen3_language_hint_covers_official_languages_and_rejects_unknown_codes() {
        for (input, expected) in [
            ("zh-CN", "Chinese"),
            ("zh_HK", "Cantonese"),
            ("yue", "Cantonese"),
            ("en-US", "English"),
            ("fi", "Finnish"),
            ("fi-FI", "Finnish"),
            ("da", "Danish"),
            ("cs", "Czech"),
            ("fa", "Persian"),
            ("farsi", "Persian"),
            ("el", "Greek"),
            ("ro", "Romanian"),
            ("hu", "Hungarian"),
            ("ms", "Malay"),
            ("fil", "Filipino"),
            ("tl", "Filipino"),
            ("mk", "Macedonian"),
        ] {
            assert_eq!(
                normalize_qwen3_language_hint(input).as_deref(),
                Some(expected),
                "unexpected mapping for '{input}'"
            );
        }

        for unknown in ["", "   ", "auto", "AUTO", "zz", "xx-YY", "klingon", "123"] {
            assert_eq!(
                normalize_qwen3_language_hint(unknown),
                None,
                "unknown hint '{unknown}' must fall back to auto detection"
            );
        }
    }
}
