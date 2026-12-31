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

//! Pure-Rust GPT-2 / Qwen2 / Qwen3 byte-level BPE tokenizer loaded directly from GGUF metadata.
//!
//! Avoids C/C++ tokenizer bindings so desktop builds remain 100% pure Rust and
//! ASF Category A compliant. Uses an exact Qwen2 pre-tokenizer scanner, GPT-2
//! byte-to-unicode mapping prior to vocabulary lookup, and a zero-allocation
//! token-ID linked list with a min-heap merge queue so long unspaced CJK inputs
//! encode in `O(n log n)`.

use candle_core::quantized::gguf_file::{Content, Value as GgufValue};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub role: &'static str,
    pub content: String,
}

/// Structured token segments for a ChatML prompt so context budgeting can trim
/// older middle history turns on whole turn boundaries while guaranteeing that
/// leading system instructions, the latest user turn, and the assistant
/// generation prefix are never silently truncated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedChatPrompt {
    pub system_tokens: Vec<u32>,
    pub history_turns: Vec<Vec<u32>>,
    pub latest_user_turn: Option<Vec<u32>>,
    pub generation_prefix: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct GgufBpeTokenizer {
    token_to_id: HashMap<String, u32>,
    id_to_bytes: Vec<Option<Vec<u8>>>,
    special_token_ids: HashSet<u32>,
    /// Token-ID pair -> `(merge_rank, merged_token_id)` for zero-clone `O(n log n)` BPE.
    merge_table: HashMap<(u32, u32), (usize, u32)>,
    /// GPT-2 byte (0..=255) -> byte-unicode scalar used by GGUF `tokenizer.ggml.tokens`.
    byte_to_char: [char; 256],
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
                if let Some((a, b)) = line.split_once(' ')
                    && let (Some(&left_id), Some(&right_id)) =
                        (token_to_id.get(a), token_to_id.get(b))
                {
                    let mut merged = String::with_capacity(a.len() + b.len());
                    merged.push_str(a);
                    merged.push_str(b);
                    if let Some(&merged_id) = token_to_id.get(&merged) {
                        merge_table
                            .entry((left_id, right_id))
                            .or_insert((rank, merged_id));
                    }
                }
            }
        }

        let mut eos_token_ids = Vec::new();
        if let Some(eos) = read_u32(&content.metadata, "tokenizer.ggml.eos_token_id") {
            eos_token_ids.push(eos);
        }
        let im_start_id = token_to_id.get("<|im_start|>").copied();
        let im_end_id = token_to_id.get("<|im_end|>").copied();
        let think_open_id = token_to_id.get("<think>").copied();
        let think_close_id = token_to_id.get("</think>").copied();

        for extra in [
            im_end_id,
            token_to_id.get("<|endoftext|>").copied(),
            token_to_id.get("<|eot_id|>").copied(),
        ]
        .into_iter()
        .flatten()
        {
            if !eos_token_ids.contains(&extra) {
                eos_token_ids.push(extra);
            }
        }

        Ok(Self {
            token_to_id,
            id_to_bytes,
            special_token_ids,
            merge_table,
            byte_to_char,
            byte_token_ids,
            eos_token_ids,
            im_start_id,
            im_end_id,
            think_open_id,
            think_close_id,
        })
    }

    pub fn is_eos(&self, token_id: u32) -> bool {
        self.eos_token_ids.contains(&token_id)
    }

    pub fn think_open_id(&self) -> Option<u32> {
        self.think_open_id
    }

    pub fn think_close_id(&self) -> Option<u32> {
        self.think_close_id
    }

    pub fn vocab_size(&self) -> usize {
        self.id_to_bytes.len()
    }

    /// Encode plain UTF-8 text into BPE token IDs using Qwen2 pre-tokenization
    /// and GPT-2 byte-unicode BPE merges.
    pub fn encode(&self, text: &str) -> Vec<u32> {
        let mut ids = Vec::new();
        for chunk in split_qwen2_pretoken_chunks(text) {
            self.encode_chunk(chunk, &mut ids);
        }
        ids
    }

    /// Encode a ChatML prompt into semantic segments (`system_tokens`,
    /// `history_turns`, `latest_user_turn`, `generation_prefix`) for
    /// turn-aware context budgeting.
    pub fn encode_chat_prompt_segments(
        &self,
        messages: &[ChatMessage],
        disable_thinking: bool,
    ) -> EncodedChatPrompt {
        let mut system_tokens = Vec::new();
        let mut non_system_turns: Vec<(&str, Vec<u32>)> = Vec::new();
        let mut in_leading_system = true;

        let chatml = self.im_start_id.zip(self.im_end_id);
        let nl = if chatml.is_some() {
            self.encode("\n")
        } else {
            Vec::new()
        };

        for msg in messages {
            let mut turn_tokens = Vec::new();
            if let Some((im_start, im_end)) = chatml {
                turn_tokens.push(im_start);
                turn_tokens.extend(self.encode(msg.role));
                turn_tokens.extend(&nl);
                turn_tokens.extend(self.encode(&msg.content));
                turn_tokens.push(im_end);
                turn_tokens.extend(&nl);
            } else {
                turn_tokens.extend(self.encode(msg.role));
                turn_tokens.extend(self.encode(": "));
                turn_tokens.extend(self.encode(&msg.content));
                turn_tokens.extend(self.encode("\n"));
            }

            if in_leading_system && msg.role == "system" {
                system_tokens.extend(turn_tokens);
            } else {
                in_leading_system = false;
                non_system_turns.push((msg.role, turn_tokens));
            }
        }

        // Preserve at least the latest user turn (plus any trailing turns after it, or
        // the last non-system turn if no explicit user turn exists).
        let latest_user_turn = if let Some(last_user_idx) = non_system_turns
            .iter()
            .rposition(|(role, _)| *role == "user")
        {
            let tail: Vec<u32> = non_system_turns
                .drain(last_user_idx..)
                .flat_map(|(_, toks)| toks)
                .collect();
            Some(tail)
        } else {
            non_system_turns.pop().map(|(_, toks)| toks)
        };
        let history_turns: Vec<Vec<u32>> =
            non_system_turns.into_iter().map(|(_, toks)| toks).collect();

        let mut generation_prefix = Vec::new();
        if let Some((im_start, _)) = chatml {
            generation_prefix.push(im_start);
            generation_prefix.extend(self.encode("assistant"));
            generation_prefix.extend(&nl);
            if disable_thinking
                && let (Some(open), Some(close)) = (self.think_open_id, self.think_close_id)
            {
                // Matches Qwen3 GGUF `tokenizer.chat_template`:
                // `<|im_start|>assistant\n<think>\n\n</think>\n\n`
                let double_nl = self.encode("\n\n");
                generation_prefix.push(open);
                generation_prefix.extend(&double_nl);
                generation_prefix.push(close);
                generation_prefix.extend(&double_nl);
            }
        }

        EncodedChatPrompt {
            system_tokens,
            history_turns,
            latest_user_turn,
            generation_prefix,
        }
    }

    /// Encode Qwen3 ChatML prompt tokens without truncation.
    pub fn encode_chat_prompt(&self, messages: &[ChatMessage], disable_thinking: bool) -> Vec<u32> {
        let segs = self.encode_chat_prompt_segments(messages, disable_thinking);
        let mut tokens = segs.system_tokens;
        for turn in segs.history_turns {
            tokens.extend(turn);
        }
        if let Some(latest) = segs.latest_user_turn {
            tokens.extend(latest);
        }
        tokens.extend(segs.generation_prefix);
        if tokens.is_empty() {
            tokens.push(0);
        }
        tokens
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

    /// Decode a slice of token IDs into a UTF-8 string (lossy on partial sequences).
    pub fn decode(&self, token_ids: &[u32], skip_special: bool) -> String {
        let mut bytes = Vec::new();
        for &id in token_ids {
            if let Some(piece) = self.token_bytes(id, skip_special) {
                bytes.extend_from_slice(piece);
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Encode a single pre-tokenized chunk using GPT-2 byte-unicode mapping and
    /// `O(n log n)` indexed doubly-linked list + min-heap BPE merges.
    ///
    /// Always maps raw UTF-8 bytes through `byte_to_char` before querying
    /// `token_to_id` so non-ASCII characters (e.g. `é`, `Ġ`, `Ċ`, `ā`) never
    /// collide with single-byte GPT-2 byte-unicode keys.
    fn encode_chunk(&self, chunk: &str, out: &mut Vec<u32>) {
        if chunk.is_empty() {
            return;
        }

        // Always run BPE merges on GPT-2 byte-unicode mapped symbols so merge
        // priority matches the reference tokenizer even when whole-chunk entries
        // appear in the vocabulary.
        let bytes = chunk.as_bytes();
        if bytes.len() == 1 {
            if let Some(id) = self.byte_token_ids[bytes[0] as usize] {
                out.push(id);
                return;
            }
            let mapped = self.byte_to_char[bytes[0] as usize].to_string();
            if let Some(&id) = self.token_to_id.get(&mapped) {
                out.push(id);
            }
            return;
        }

        let mut token_ids: Vec<u32> = Vec::with_capacity(bytes.len());
        let mut all_mapped = true;
        for &b in bytes {
            if let Some(id) = self.byte_token_ids[b as usize] {
                token_ids.push(id);
            } else {
                all_mapped = false;
                break;
            }
        }
        if !all_mapped {
            // Minimal fallback for tiny synthetic vocabularies lacking full 256-byte coverage:
            // check GPT-2 byte-unicode mapped string first, then ASCII-only byte lookup.
            let mapped: String = bytes
                .iter()
                .map(|&b| self.byte_to_char[b as usize])
                .collect();
            if let Some(&id) = self.token_to_id.get(&mapped)
                && !self.special_token_ids.contains(&id)
            {
                out.push(id);
                return;
            }
            for &b in bytes {
                if let Some(id) = self.byte_token_ids[b as usize] {
                    out.push(id);
                }
            }
            return;
        }

        if token_ids.len() == 1 || self.merge_table.is_empty() {
            out.extend_from_slice(&token_ids);
            return;
        }

        // Indexed doubly-linked list of token IDs + min-heap keyed by (rank, left_idx).
        let n = token_ids.len();
        let mut prev: Vec<usize> = (0..n)
            .map(|i| if i == 0 { usize::MAX } else { i - 1 })
            .collect();
        let mut next: Vec<usize> = (0..n)
            .map(|i| if i + 1 == n { usize::MAX } else { i + 1 })
            .collect();
        let mut alive = vec![true; n];
        // Reverse<(rank, left_index, expected_left_id, expected_right_id)>
        let mut heap: BinaryHeap<Reverse<(usize, usize, u32, u32)>> = BinaryHeap::with_capacity(n);

        for i in 0..(n - 1) {
            let left_id = token_ids[i];
            let right_id = token_ids[i + 1];
            if let Some(&(rank, _)) = self.merge_table.get(&(left_id, right_id)) {
                heap.push(Reverse((rank, i, left_id, right_id)));
            }
        }

        while let Some(Reverse((_, left_idx, expected_left, expected_right))) = heap.pop() {
            if !alive[left_idx] {
                continue;
            }
            let right_idx = next[left_idx];
            if right_idx == usize::MAX || !alive[right_idx] {
                continue;
            }
            if token_ids[left_idx] != expected_left || token_ids[right_idx] != expected_right {
                continue;
            }
            let Some(&(_, merged_id)) = self.merge_table.get(&(expected_left, expected_right))
            else {
                continue;
            };

            // Merge right_idx into left_idx.
            token_ids[left_idx] = merged_id;
            alive[right_idx] = false;
            let after_right = next[right_idx];
            next[left_idx] = after_right;
            if after_right != usize::MAX {
                prev[after_right] = left_idx;
            }

            let before_left = prev[left_idx];
            if before_left != usize::MAX && alive[before_left] {
                let bl_id = token_ids[before_left];
                if let Some(&(rank, _)) = self.merge_table.get(&(bl_id, merged_id)) {
                    heap.push(Reverse((rank, before_left, bl_id, merged_id)));
                }
            }
            if after_right != usize::MAX && alive[after_right] {
                let ar_id = token_ids[after_right];
                if let Some(&(rank, _)) = self.merge_table.get(&(merged_id, ar_id)) {
                    heap.push(Reverse((rank, left_idx, merged_id, ar_id)));
                }
            }
        }

        let mut cursor = 0usize;
        while cursor != usize::MAX {
            if alive[cursor] {
                out.push(token_ids[cursor]);
            }
            cursor = next[cursor];
        }
    }
}

/// Stateful incremental UTF-8 stream decoder that buffers incomplete trailing
/// multi-byte code points until the next token completes them.
#[derive(Default)]
pub struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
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
                        if let Ok(prefix) = std::str::from_utf8(&self.pending[..valid_up_to]) {
                            out.push_str(prefix);
                        }
                        self.pending.drain(..valid_up_to);
                    }
                    if let Some(error_len) = err.error_len() {
                        out.push(char::REPLACEMENT_CHARACTER);
                        self.pending.drain(..error_len);
                    } else {
                        // Incomplete multi-byte sequence at the end; wait for next token.
                        break;
                    }
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let remainder = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        remainder
    }
}

/// Streaming filter that strips Qwen3 `<think>...</think>` scratchpad blocks
/// when thinking is disabled, even if tag boundaries straddle token chunks.
pub struct ThinkBlockFilter {
    strip_thinking: bool,
    inside_think: bool,
    leading_ws_stripped: bool,
    carry: String,
}

impl ThinkBlockFilter {
    pub fn new(strip_thinking: bool) -> Self {
        Self {
            strip_thinking,
            inside_think: false,
            leading_ws_stripped: !strip_thinking,
            carry: String::new(),
        }
    }

    pub fn push(&mut self, chunk: &str) -> String {
        if !self.strip_thinking {
            return chunk.to_owned();
        }
        self.carry.push_str(chunk);
        let mut emitted = String::new();

        loop {
            if self.inside_think {
                if let Some(close_idx) = self.carry.find("</think>") {
                    self.carry.drain(..close_idx + "</think>".len());
                    self.inside_think = false;
                    self.leading_ws_stripped = false;
                } else {
                    // Retain up to `"</think>".len() - 1` trailing bytes for split tags.
                    let keep = "</think>".len().saturating_sub(1);
                    if self.carry.len() > keep {
                        let drain_to = floor_char_boundary(&self.carry, self.carry.len() - keep);
                        self.carry.drain(..drain_to);
                    }
                    break;
                }
            } else if let Some(open_idx) = self.carry.find("<think>") {
                let before = self.carry[..open_idx].to_owned();
                self.carry.drain(..open_idx + "<think>".len());
                self.append_visible(&before, &mut emitted);
                self.inside_think = true;
            } else {
                let keep = "<think>".len().saturating_sub(1);
                if self.carry.len() > keep {
                    let emit_to = floor_char_boundary(&self.carry, self.carry.len() - keep);
                    let prefix = self.carry[..emit_to].to_owned();
                    self.carry.drain(..emit_to);
                    self.append_visible(&prefix, &mut emitted);
                }
                break;
            }
        }
        emitted
    }

    pub fn finish(&mut self) -> String {
        if !self.strip_thinking || self.inside_think {
            self.carry.clear();
            return String::new();
        }
        let rest = std::mem::take(&mut self.carry);
        let mut emitted = String::new();
        self.append_visible(&rest, &mut emitted);
        emitted
    }

    fn append_visible(&mut self, text: &str, out: &mut String) {
        if self.leading_ws_stripped {
            out.push_str(text);
            return;
        }
        let trimmed = text.trim_start_matches(['\n', '\r']);
        if !trimmed.is_empty() {
            self.leading_ws_stripped = true;
            out.push_str(trimmed);
        }
    }
}

/// Incremental stream delta emitted by local Qwen3 generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalStreamDelta {
    /// Reasoning scratchpad content parsed from Qwen3 `<think>...</think>` blocks.
    Thinking(String),
    /// Visible final assistant response text.
    Text(String),
}

/// Streaming parser that handles Qwen3 `<think>...</think>` blocks across
/// arbitrary chunk/UTF-8 boundaries:
///
/// - When `disable_thinking` is `true`, strips `<think>...</think>` completely
///   and emits only `LocalStreamDelta::Text` (matching `ThinkBlockFilter`).
/// - When `disable_thinking` is `false`, splits `<think>...</think>` content
///   into `LocalStreamDelta::Thinking` and surrounding response text into
///   `LocalStreamDelta::Text`.
pub struct ThinkStreamParser {
    disable_thinking: bool,
    inside_think: bool,
    think_ws_stripped: bool,
    text_ws_stripped: bool,
    /// Trailing newlines held inside a `<think>` block so interior line breaks
    /// are preserved while blank lines immediately preceding `</think>` are trimmed.
    pending_think_newlines: String,
    carry: String,
}

impl ThinkStreamParser {
    pub fn new(disable_thinking: bool) -> Self {
        Self {
            disable_thinking,
            inside_think: false,
            think_ws_stripped: false,
            text_ws_stripped: false,
            pending_think_newlines: String::new(),
            carry: String::new(),
        }
    }

    pub fn is_inside_think(&self) -> bool {
        self.inside_think
    }

    pub fn push(&mut self, chunk: &str) -> Vec<LocalStreamDelta> {
        if chunk.is_empty() {
            return Vec::new();
        }
        self.carry.push_str(chunk);
        let mut out = Vec::new();

        loop {
            if self.inside_think {
                if let Some(close_idx) = self.carry.find("</think>") {
                    let before = self.carry[..close_idx].to_owned();
                    self.carry.drain(..close_idx + "</think>".len());
                    if !self.disable_thinking {
                        let cleaned = before.trim_end_matches(['\n', '\r']);
                        self.push_thinking(cleaned, &mut out);
                    }
                    self.pending_think_newlines.clear();
                    self.inside_think = false;
                    self.text_ws_stripped = false;
                } else {
                    let keep = "</think>".len().saturating_sub(1);
                    if self.carry.len() > keep {
                        let drain_to = floor_char_boundary(&self.carry, self.carry.len() - keep);
                        let prefix = self.carry[..drain_to].to_owned();
                        self.carry.drain(..drain_to);
                        if !self.disable_thinking {
                            self.push_thinking(&prefix, &mut out);
                        }
                    }
                    break;
                }
            } else if let Some(open_idx) = self.carry.find("<think>") {
                let before = self.carry[..open_idx].to_owned();
                self.carry.drain(..open_idx + "<think>".len());
                self.push_text(&before, &mut out);
                self.inside_think = true;
                self.think_ws_stripped = false;
                self.pending_think_newlines.clear();
            } else {
                let keep = "<think>".len().saturating_sub(1);
                if self.carry.len() > keep {
                    let emit_to = floor_char_boundary(&self.carry, self.carry.len() - keep);
                    let prefix = self.carry[..emit_to].to_owned();
                    self.carry.drain(..emit_to);
                    self.push_text(&prefix, &mut out);
                }
                break;
            }
        }
        out
    }

    pub fn finish(&mut self) -> Vec<LocalStreamDelta> {
        let rest = std::mem::take(&mut self.carry);
        let mut out = Vec::new();
        if self.inside_think {
            if !self.disable_thinking {
                let cleaned = rest.trim_end_matches(['\n', '\r']);
                self.push_thinking(cleaned, &mut out);
            }
            self.pending_think_newlines.clear();
        } else {
            self.push_text(&rest, &mut out);
        }
        out
    }

    fn push_thinking(&mut self, text: &str, out: &mut Vec<LocalStreamDelta>) {
        if text.is_empty() {
            return;
        }
        let body_without_trailing_nl = text.trim_end_matches(['\n', '\r']);
        let trailing_nl = &text[body_without_trailing_nl.len()..];

        if body_without_trailing_nl.is_empty() {
            if self.think_ws_stripped {
                self.pending_think_newlines.push_str(trailing_nl);
            }
            return;
        }

        let content = if self.think_ws_stripped {
            body_without_trailing_nl
        } else {
            let trimmed = body_without_trailing_nl.trim_start_matches(['\n', '\r']);
            if trimmed.is_empty() {
                return;
            }
            self.think_ws_stripped = true;
            trimmed
        };

        let mut combined = String::new();
        if !self.pending_think_newlines.is_empty() {
            combined.push_str(&self.pending_think_newlines);
            self.pending_think_newlines.clear();
        }
        combined.push_str(content);
        if !trailing_nl.is_empty() {
            self.pending_think_newlines.push_str(trailing_nl);
        }

        if let Some(LocalStreamDelta::Thinking(prev)) = out.last_mut() {
            prev.push_str(&combined);
        } else {
            out.push(LocalStreamDelta::Thinking(combined));
        }
    }

    fn push_text(&mut self, text: &str, out: &mut Vec<LocalStreamDelta>) {
        let slice = if self.text_ws_stripped {
            text
        } else {
            let trimmed = text.trim_start_matches(['\n', '\r']);
            if trimmed.is_empty() {
                return;
            }
            self.text_ws_stripped = true;
            trimmed
        };
        if slice.is_empty() {
            return;
        }
        if let Some(LocalStreamDelta::Text(prev)) = out.last_mut() {
            prev.push_str(slice);
        } else {
            out.push(LocalStreamDelta::Text(slice.to_owned()));
        }
    }
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[inline]
fn is_unicode_number(ch: char) -> bool {
    ch.is_numeric()
}

#[inline]
fn is_unicode_letter(ch: char) -> bool {
    // Rust's `char::is_alphabetic()` includes Unicode `Nl` letter-numbers (e.g. Roman numerals),
    // which Unicode regex `\p{N}` classifies as numbers rather than `\p{L}`.
    ch.is_alphabetic() && !ch.is_numeric()
}

/// Exact zero-dependency scanner matching the official Qwen2 / Qwen3 pre-tokenizer regex:
/// `(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+`
pub(crate) fn split_qwen2_pretoken_chunks(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let len = text.len();
    let mut pos = 0usize;

    while pos < len {
        let rest = &text[pos..];
        let mut chars = rest.char_indices();
        let Some((_, first)) = chars.next() else {
            break;
        };
        let first_end = first.len_utf8();

        // Branch 1: (?i:'s|'t|'re|'ve|'m|'ll|'d)
        if first == '\'' {
            let after = rest.as_bytes();
            if after.len() >= 3 {
                let b1 = after[1].to_ascii_lowercase();
                let b2 = after[2].to_ascii_lowercase();
                if matches!((b1, b2), (b'r', b'e') | (b'v', b'e') | (b'l', b'l')) {
                    out.push(&text[pos..pos + 3]);
                    pos += 3;
                    continue;
                }
            }
            if after.len() >= 2 {
                let b1 = after[1].to_ascii_lowercase();
                if matches!(b1, b's' | b't' | b'm' | b'd') {
                    out.push(&text[pos..pos + 2]);
                    pos += 2;
                    continue;
                }
            }
        }

        // Branch 2: [^\r\n\p{L}\p{N}]?\p{L}+
        if is_unicode_letter(first) {
            let mut end = first_end;
            for (idx, ch) in chars {
                if is_unicode_letter(ch) {
                    end = idx + ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push(&text[pos..pos + end]);
            pos += end;
            continue;
        }
        if first != '\r'
            && first != '\n'
            && !is_unicode_number(first)
            && let Some((next_idx, second)) = chars.next()
            && is_unicode_letter(second)
        {
            let mut end = next_idx + second.len_utf8();
            for (idx, ch) in chars {
                if is_unicode_letter(ch) {
                    end = idx + ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push(&text[pos..pos + end]);
            pos += end;
            continue;
        }

        // Branch 3: \p{N} (single digit/number character)
        if is_unicode_number(first) {
            out.push(&text[pos..pos + first_end]);
            pos += first_end;
            continue;
        }

        // Branch 4:  ?[^\s\p{L}\p{N}]+[\r\n]*
        let is_punct_start =
            !first.is_whitespace() && !is_unicode_letter(first) && !is_unicode_number(first);
        let is_space_punct_start = first == ' '
            && rest[first_end..].chars().next().is_some_and(|ch| {
                !ch.is_whitespace() && !is_unicode_letter(ch) && !is_unicode_number(ch)
            });
        if is_punct_start || is_space_punct_start {
            let scan_from = if is_space_punct_start { first_end } else { 0 };
            let mut end = scan_from;
            for (rel_idx, ch) in rest[scan_from..].char_indices() {
                if !ch.is_whitespace() && !is_unicode_letter(ch) && !is_unicode_number(ch) {
                    end = scan_from + rel_idx + ch.len_utf8();
                } else {
                    break;
                }
            }
            for (_, ch) in rest[end..].char_indices() {
                if ch == '\r' || ch == '\n' {
                    end += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push(&text[pos..pos + end]);
            pos += end;
            continue;
        }

        // Branch 5 / 6 / 7: \s*[\r\n]+ | \s+(?!\S) | \s+
        if first.is_whitespace() {
            let mut ws_end = 0usize;
            let mut prev_ws_start = 0usize;
            let mut ws_count = 0usize;
            let mut last_nl_end = None;
            for (idx, ch) in rest.char_indices() {
                if ch.is_whitespace() {
                    prev_ws_start = idx;
                    ws_end = idx + ch.len_utf8();
                    ws_count += 1;
                    if ch == '\r' || ch == '\n' {
                        last_nl_end = Some(ws_end);
                    }
                } else {
                    break;
                }
            }
            // Branch 5: \s*[\r\n]+
            if let Some(nl_end) = last_nl_end {
                out.push(&text[pos..pos + nl_end]);
                pos += nl_end;
                continue;
            }
            // Branch 6: \s+(?!\S) — followed by non-whitespace and at least 2 whitespace chars
            if pos + ws_end < len && ws_count > 1 {
                out.push(&text[pos..pos + prev_ws_start]);
                pos += prev_ws_start;
                continue;
            }
            // Branch 7: \s+
            out.push(&text[pos..pos + ws_end]);
            pos += ws_end;
            continue;
        }

        // Defensive fallback (unreachable for valid UTF-8)
        out.push(&text[pos..pos + first_end]);
        pos += first_end;
    }

    out
}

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
    for (b, c_u32) in bs.into_iter().zip(cs) {
        if let Some(ch) = char::from_u32(c_u32) {
            byte_to_char[b as usize] = ch;
            char_to_byte.insert(ch, b);
        }
    }
    (byte_to_char, char_to_byte)
}

fn read_string_array(metadata: &HashMap<String, GgufValue>, key: &str) -> Option<Vec<String>> {
    match metadata.get(key)? {
        GgufValue::Array(items) => Some(
            items
                .iter()
                .filter_map(|item| match item {
                    GgufValue::String(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    }
}

fn read_u32_array(metadata: &HashMap<String, GgufValue>, key: &str) -> Option<Vec<u32>> {
    match metadata.get(key)? {
        GgufValue::Array(items) => Some(items.iter().filter_map(value_as_u32).collect()),
        _ => None,
    }
}

fn read_u32(metadata: &HashMap<String, GgufValue>, key: &str) -> Option<u32> {
    metadata.get(key).and_then(value_as_u32)
}

fn value_as_u32(val: &GgufValue) -> Option<u32> {
    match val {
        GgufValue::U8(v) => Some(u32::from(*v)),
        GgufValue::I8(v) => u32::try_from(*v).ok(),
        GgufValue::U16(v) => Some(u32::from(*v)),
        GgufValue::I16(v) => u32::try_from(*v).ok(),
        GgufValue::U32(v) => Some(*v),
        GgufValue::I32(v) => u32::try_from(*v).ok(),
        GgufValue::U64(v) => u32::try_from(*v).ok(),
        GgufValue::I64(v) => u32::try_from(*v).ok(),
        _ => None,
    }
}
