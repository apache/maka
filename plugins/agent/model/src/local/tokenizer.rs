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

//! Pure-Rust GPT-2 / Qwen3 byte-level BPE tokenizer loaded directly from GGUF metadata.
//!
//! Avoids C/C++ tokenizer bindings so desktop builds remain 100% pure Rust and
//! ASF Category A compliant. Uses a zero-allocation token-ID linked list with a
//! min-heap merge queue so long unspaced CJK inputs encode in `O(n log n)`.

use candle_core::quantized::gguf_file::{Content, Value as GgufValue};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub role: &'static str,
    pub content: String,
}

#[derive(Clone, Debug)]
pub struct GgufBpeTokenizer {
    token_to_id: HashMap<String, u32>,
    id_to_bytes: Vec<Option<Vec<u8>>>,
    special_token_ids: HashSet<u32>,
    /// Token-ID pair -> `(merge_rank, merged_token_id)` for zero-clone `O(n log n)` BPE.
    merge_table: HashMap<(u32, u32), (usize, u32)>,
    /// Direct raw byte (0..=255) -> single-byte vocabulary token ID.
    byte_token_ids: [Option<u32>; 256],
    eos_token_ids: Vec<u32>,
    im_start_id: Option<u32>,
    im_end_id: Option<u32>,
    think_open_id: Option<u32>,
    think_close_id: Option<u32>,
}

impl GgufBpeTokenizer {
    /// Load tokenizer vocabulary, BPE merges, and special tokens from GGUF metadata.
    pub fn from_gguf(content: &Content) -> Result<Self, String> {
        let tokens = read_string_array(&content.metadata, "tokenizer.ggml.tokens")
            .ok_or_else(|| "GGUF missing tokenizer.ggml.tokens array".to_owned())?;
        if tokens.is_empty() {
            return Err("GGUF tokenizer.ggml.tokens is empty".to_owned());
        }

        let token_types = read_u32_array(&content.metadata, "tokenizer.ggml.token_type");
        let (byte_to_char, char_to_byte) = gpt2_byte_unicode_tables();

        let mut token_to_id = HashMap::with_capacity(tokens.len());
        let mut id_to_bytes = Vec::with_capacity(tokens.len());
        let mut special_token_ids = HashSet::new();

        for (idx, piece) in tokens.iter().enumerate() {
            let id = idx as u32;
            token_to_id.insert(piece.clone(), id);
            // GGUF token_type: 3 = CONTROL (special tokens)
            let is_control = token_types
                .as_ref()
                .and_then(|types| types.get(idx).copied())
                .is_some_and(|ty| ty == 3);
            if is_control
                || matches!(
                    piece.as_str(),
                    "<|endoftext|>" | "<|im_start|>" | "<|im_end|>" | "<|eot_id|>"
                )
            {
                special_token_ids.insert(id);
            }

            if is_control {
                id_to_bytes.push(None);
                continue;
            }

            let mut decoded = Vec::with_capacity(piece.len());
            let mut all_gpt2 = true;
            for ch in piece.chars() {
                if let Some(&b) = char_to_byte.get(&ch) {
                    decoded.push(b);
                } else {
                    all_gpt2 = false;
                    break;
                }
            }
            if all_gpt2 {
                id_to_bytes.push(Some(decoded));
            } else {
                id_to_bytes.push(Some(piece.as_bytes().to_vec()));
            }
        }

        let mut byte_token_ids = [None; 256];
        for (byte_val, slot) in byte_token_ids.iter_mut().enumerate() {
            let gpt2_piece = byte_to_char[byte_val].to_string();
            if let Some(&id) = token_to_id.get(&gpt2_piece) {
                *slot = Some(id);
            } else if byte_val < 128 {
                let ascii_piece = (byte_val as u8 as char).to_string();
                if let Some(&id) = token_to_id.get(&ascii_piece) {
                    *slot = Some(id);
                }
            }
        }

        let mut merge_table = HashMap::new();
        if let Some(merges) = read_string_array(&content.metadata, "tokenizer.ggml.merges") {
            merge_table.reserve(merges.len());
            for (rank, line) in merges.into_iter().enumerate() {
                if let Some((left, right)) = line.split_once(' ')
                    && let (Some(&left_id), Some(&right_id)) =
                        (token_to_id.get(left), token_to_id.get(right))
                {
                    let mut merged = String::with_capacity(left.len() + right.len());
                    merged.push_str(left);
                    merged.push_str(right);
                    if let Some(&merged_id) = token_to_id.get(&merged) {
                        merge_table
                            .entry((left_id, right_id))
                            .or_insert((rank, merged_id));
                    }
                }
            }
        }

        let im_start_id = token_to_id.get("<|im_start|>").copied();
        let im_end_id = token_to_id.get("<|im_end|>").copied();
        let endoftext_id = token_to_id.get("<|endoftext|>").copied();
        let think_open_id = token_to_id.get("<think>").copied();
        let think_close_id = token_to_id.get("</think>").copied();

        let mut eos_token_ids = Vec::new();
        if let Some(eos) = read_u32_scalar(&content.metadata, "tokenizer.ggml.eos_token_id") {
            eos_token_ids.push(eos);
        }
        for candidate in [im_end_id, endoftext_id].into_iter().flatten() {
            if !eos_token_ids.contains(&candidate) {
                eos_token_ids.push(candidate);
            }
        }

        Ok(Self {
            token_to_id,
            id_to_bytes,
            special_token_ids,
            merge_table,
            byte_token_ids,
            eos_token_ids,
            im_start_id,
            im_end_id,
            think_open_id,
            think_close_id,
        })
    }

    pub fn vocab_size(&self) -> usize {
        self.id_to_bytes.len()
    }

    pub fn is_eos(&self, token_id: u32) -> bool {
        self.eos_token_ids.contains(&token_id)
    }

    pub fn eos_token_ids(&self) -> &[u32] {
        &self.eos_token_ids
    }

    /// Encode plain UTF-8 text into BPE token IDs.
    pub fn encode(&self, text: &str) -> Vec<u32> {
        if text.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for chunk in split_pretoken_chunks(text) {
            self.encode_chunk(chunk, &mut out);
        }
        out
    }

    /// Encode Qwen3 ChatML prompt tokens and return `(tokens, system_prefix_len)`
    /// where `system_prefix_len` is the number of leading tokens belonging to
    /// system messages (preserved during overlong prompt truncation).
    pub fn encode_chat_prompt_with_system_prefix(
        &self,
        messages: &[ChatMessage],
        disable_thinking: bool,
    ) -> (Vec<u32>, usize) {
        let mut tokens = Vec::new();
        let mut system_prefix_len = 0usize;
        let mut in_leading_system = true;

        if let (Some(im_start), Some(im_end)) = (self.im_start_id, self.im_end_id) {
            let nl = self.encode("\n");
            for msg in messages {
                tokens.push(im_start);
                tokens.extend(self.encode(msg.role));
                tokens.extend(&nl);
                tokens.extend(self.encode(&msg.content));
                tokens.push(im_end);
                tokens.extend(&nl);
                if in_leading_system && msg.role == "system" {
                    system_prefix_len = tokens.len();
                } else {
                    in_leading_system = false;
                }
            }
            tokens.push(im_start);
            tokens.extend(self.encode("assistant"));
            tokens.extend(&nl);
            if disable_thinking
                && let (Some(open), Some(close)) = (self.think_open_id, self.think_close_id)
            {
                tokens.push(open);
                tokens.extend(self.encode("\n\n"));
                tokens.push(close);
                tokens.extend(&nl);
            }
        } else {
            for msg in messages {
                tokens.extend(self.encode(msg.role));
                tokens.extend(self.encode(": "));
                tokens.extend(self.encode(&msg.content));
                tokens.extend(self.encode("\n"));
                if in_leading_system && msg.role == "system" {
                    system_prefix_len = tokens.len();
                } else {
                    in_leading_system = false;
                }
            }
        }
        if tokens.is_empty() {
            tokens.push(0);
        }
        (tokens, system_prefix_len)
    }

    /// Encode Qwen3 ChatML prompt tokens.
    pub fn encode_chat_prompt(&self, messages: &[ChatMessage], disable_thinking: bool) -> Vec<u32> {
        self.encode_chat_prompt_with_system_prefix(messages, disable_thinking)
            .0
    }

    /// Decode a single token to raw bytes if non-special.
    pub fn token_bytes(&self, token_id: u32, skip_special: bool) -> Option<&[u8]> {
        if skip_special && self.special_token_ids.contains(&token_id) {
            return None;
        }
        self.id_to_bytes
            .get(token_id as usize)
            .and_then(|entry| entry.as_deref())
    }

    /// Decode a slice of token IDs to UTF-8 text.
    pub fn decode(&self, token_ids: &[u32], skip_special: bool) -> String {
        let mut bytes = Vec::with_capacity(token_ids.len() * 3);
        for &id in token_ids {
            if let Some(piece) = self.token_bytes(id, skip_special) {
                bytes.extend_from_slice(piece);
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn encode_chunk(&self, chunk: &str, out: &mut Vec<u32>) {
        // Fast path for exact whole-chunk vocabulary match (also covers synthetic
        // word-level test vocabularies without per-byte entries).
        if let Some(&id) = self.token_to_id.get(chunk) {
            out.push(id);
            return;
        }

        let raw_bytes = chunk.as_bytes();
        let mut tokens: Vec<u32> = Vec::with_capacity(raw_bytes.len());
        for &b in raw_bytes {
            if let Some(id) = self.byte_token_ids[b as usize] {
                tokens.push(id);
            }
        }
        if tokens.is_empty() {
            return;
        }
        if self.merge_table.is_empty() || tokens.len() <= 1 {
            out.extend_from_slice(&tokens);
            return;
        }

        // O(n log n) doubly-linked list + min-heap BPE merge with zero String clones.
        let n = tokens.len();
        const NONE: usize = usize::MAX;
        let mut prev = vec![NONE; n];
        let mut next = vec![NONE; n];
        let mut alive = vec![true; n];
        for i in 0..n {
            if i > 0 {
                prev[i] = i - 1;
            }
            if i + 1 < n {
                next[i] = i + 1;
            }
        }

        // Heap elements: Reverse<(rank, left_idx, left_tok, right_tok)>
        let mut heap: BinaryHeap<Reverse<(usize, usize, u32, u32)>> = BinaryHeap::with_capacity(n);
        for i in 0..(n - 1) {
            let a = tokens[i];
            let b = tokens[i + 1];
            if let Some(&(rank, _)) = self.merge_table.get(&(a, b)) {
                heap.push(Reverse((rank, i, a, b)));
            }
        }

        while let Some(Reverse((_, left, expected_a, expected_b))) = heap.pop() {
            if !alive[left] {
                continue;
            }
            let right = next[left];
            if right == NONE || !alive[right] {
                continue;
            }
            if tokens[left] != expected_a || tokens[right] != expected_b {
                continue;
            }
            let Some(&(_, merged_id)) = self.merge_table.get(&(expected_a, expected_b)) else {
                continue;
            };

            tokens[left] = merged_id;
            alive[right] = false;
            let after = next[right];
            next[left] = after;
            if after != NONE {
                prev[after] = left;
            }

            let before = prev[left];
            if before != NONE && alive[before] {
                let a = tokens[before];
                let b = tokens[left];
                if let Some(&(rank, _)) = self.merge_table.get(&(a, b)) {
                    heap.push(Reverse((rank, before, a, b)));
                }
            }
            if after != NONE && alive[after] {
                let a = tokens[left];
                let b = tokens[after];
                if let Some(&(rank, _)) = self.merge_table.get(&(a, b)) {
                    heap.push(Reverse((rank, left, a, b)));
                }
            }
        }

        let mut cursor = 0usize;
        while cursor != NONE {
            if alive[cursor] {
                out.push(tokens[cursor]);
            }
            cursor = next[cursor];
        }
    }
}

/// Incremental UTF-8 byte decoder so streamed multi-byte CJK/emoji sequences
/// are never split into replacement characters across token boundaries.
#[derive(Default)]
pub struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        self.pending.extend_from_slice(bytes);
        self.drain_valid()
    }

    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        text
    }

    fn drain_valid(&mut self) -> String {
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    out.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        let valid = std::str::from_utf8(&self.pending[..valid_up_to])
                            .expect("valid UTF-8 prefix");
                        out.push_str(valid);
                        self.pending.drain(..valid_up_to);
                    }
                    if let Some(error_len) = err.error_len() {
                        out.push(char::REPLACEMENT_CHARACTER);
                        self.pending.drain(..error_len);
                    } else {
                        break;
                    }
                }
            }
        }
        out
    }
}

/// Filters optional leading `<think>...</think>` reasoning blocks when thinking
/// output is suppressed for non-reasoning calls like dictation polish.
#[derive(Default)]
pub struct ThinkBlockFilter {
    suppress: bool,
    in_think: bool,
    seen_non_ws: bool,
    buffer: String,
}

impl ThinkBlockFilter {
    pub fn new(suppress: bool) -> Self {
        Self {
            suppress,
            in_think: false,
            seen_non_ws: false,
            buffer: String::new(),
        }
    }

    pub fn push(&mut self, chunk: &str) -> String {
        if !self.suppress {
            return chunk.to_owned();
        }
        if chunk.is_empty() {
            return String::new();
        }
        self.buffer.push_str(chunk);
        self.drain(false)
    }

    pub fn finish(&mut self) -> String {
        if !self.suppress {
            return String::new();
        }
        self.drain(true)
    }

    fn drain(&mut self, eof: bool) -> String {
        const OPEN: &str = "<think>";
        const CLOSE: &str = "</think>";
        let mut out = String::new();

        loop {
            if self.in_think {
                if let Some(end_idx) = self.buffer.find(CLOSE) {
                    let after = end_idx + CLOSE.len();
                    self.buffer.drain(..after);
                    let trim_len = self
                        .buffer
                        .bytes()
                        .take_while(|&b| b == b'\n' || b == b'\r')
                        .count();
                    if trim_len > 0 {
                        self.buffer.drain(..trim_len);
                    }
                    self.in_think = false;
                    continue;
                }
                if eof {
                    self.buffer.clear();
                } else if self.buffer.len() > CLOSE.len() {
                    let keep = CLOSE.len();
                    let drain_to = floor_char_boundary(&self.buffer, self.buffer.len() - keep);
                    self.buffer.drain(..drain_to);
                }
                break;
            }

            if !self.seen_non_ws {
                let trimmed = self.buffer.trim_start();
                if trimmed.is_empty() {
                    if eof {
                        out.push_str(&self.buffer);
                        self.buffer.clear();
                    }
                    break;
                }
                if trimmed.starts_with(OPEN) {
                    let lead = self.buffer.len() - trimmed.len();
                    self.buffer.drain(..lead + OPEN.len());
                    self.in_think = true;
                    continue;
                }
                if !eof && OPEN.starts_with(trimmed) {
                    break;
                }
                self.seen_non_ws = true;
            }

            out.push_str(&self.buffer);
            self.buffer.clear();
            break;
        }

        out
    }
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn split_pretoken_chunks(text: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut i = 0;

    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if i > start {
            let prev = text[start..i].chars().next_back().unwrap();
            let boundary = match (classify_char(prev), classify_char(ch)) {
                (CharClass::Whitespace, CharClass::Whitespace) => prev == '\n' || ch == '\n',
                (CharClass::Whitespace, CharClass::Alpha) => false,
                (CharClass::Alpha, CharClass::Alpha) => false,
                (CharClass::Digit, CharClass::Digit) => true,
                _ => true,
            };
            if boundary {
                chunks.push(&text[start..i]);
                start = i;
            }
        }
        i += ch_len;
    }
    if start < text.len() {
        chunks.push(&text[start..]);
    }
    chunks
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Alpha,
    Digit,
    Punct,
}

fn classify_char(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if ch.is_ascii_digit() {
        CharClass::Digit
    } else if ch.is_alphabetic() {
        CharClass::Alpha
    } else {
        CharClass::Punct
    }
}

/// Standard OpenAI GPT-2 / Qwen2 byte-to-unicode mapping table.
pub(crate) fn gpt2_byte_unicode_tables() -> ([char; 256], HashMap<char, u8>) {
    let mut bs: Vec<u8> = Vec::with_capacity(256);
    bs.extend(b'!'..=b'~');
    bs.extend(0xA1u8..=0xACu8);
    bs.extend(0xAEu8..=0xFFu8);

    let mut cs: Vec<u32> = bs.iter().map(|&b| u32::from(b)).collect();
    let mut n = 0u32;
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
        let ch = char::from_u32(c).expect("valid GPT-2 unicode codepoint");
        byte_to_char[b as usize] = ch;
        char_to_byte.insert(ch, b);
    }
    (byte_to_char, char_to_byte)
}

fn read_string_array(metadata: &HashMap<String, GgufValue>, key: &str) -> Option<Vec<String>> {
    let GgufValue::Array(items) = metadata.get(key)? else {
        return None;
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let GgufValue::String(s) = item else {
            return None;
        };
        out.push(s.clone());
    }
    Some(out)
}

fn read_u32_array(metadata: &HashMap<String, GgufValue>, key: &str) -> Option<Vec<u32>> {
    let GgufValue::Array(items) = metadata.get(key)? else {
        return None;
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let v = match item {
            GgufValue::U32(v) => *v,
            GgufValue::I32(v) => u32::try_from(*v).ok()?,
            GgufValue::U8(v) => u32::from(*v),
            _ => return None,
        };
        out.push(v);
    }
    Some(out)
}

fn read_u32_scalar(metadata: &HashMap<String, GgufValue>, key: &str) -> Option<u32> {
    match metadata.get(key)? {
        GgufValue::U32(v) => Some(*v),
        GgufValue::I32(v) => u32::try_from(*v).ok(),
        GgufValue::U64(v) => u32::try_from(*v).ok(),
        GgufValue::I64(v) => u32::try_from(*v).ok(),
        _ => None,
    }
}
