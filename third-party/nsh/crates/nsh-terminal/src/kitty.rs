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

//! Complete Kitty image transactions; terminal IO belongs to the embedding host.
//!
//! The host confirms the cursor origin before writing [`KittyFrame::into_wire`]
//! indivisibly. The new image requests a success reply (`q=0`) and replaces
//! the previous placement inside DEC 2026 synchronized output (atomically while
//! the terminal holds synchronization), freeing superseded image storage
//! (`d=I`). Reuse a slot only after the complete write and matching success
//! reply. Neither receipt proves monitor presentation. The sole reader ends the
//! graphics session on errors for either owned slot.

use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::{CandidateFrame, FrameDamage, FrameToken, wire};

const CHUNK_BYTES: usize = 4096;
/// Maximum number of fixed cell-aligned Kitty overlay tile slots.
pub const MAX_TILE_SLOTS: u32 = wire::MAX_FIXED_TILES;

/// Compact 256-bit set of active fixed-grid Kitty overlay tiles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TileMask(pub [u64; 4]);

impl TileMask {
    /// Empty mask with no active tiles.
    pub const EMPTY: Self = Self([0; 4]);

    /// Marks tile index active.
    #[inline]
    pub fn insert(&mut self, index: u16) {
        let i = usize::from(index);
        self.0[i >> 6] |= 1u64 << (i & 63);
    }

    /// Unions another mask into self.
    #[inline]
    pub fn merge(&mut self, other: Self) {
        for (a, b) in self.0.iter_mut().zip(other.0) {
            *a |= b;
        }
    }

    /// Whether no tiles are marked active.
    #[inline]
    pub fn is_empty(self) -> bool {
        self.0 == [0; 4]
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Negotiated Kitty image transmission medium.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum KittyTransport {
    /// Base64 PNG in 4 KiB direct APC chunks; works locally and over SSH.
    #[default]
    Direct,
    /// Raw RGBA32 transferred via a local temp file that the terminal unlinks.
    TempFile,
}

/// RAII guard for Kitty temp-file payloads; unlinks files if dropped before submission.
#[derive(Debug, Default)]
pub struct TempFiles {
    paths: Vec<PathBuf>,
}

impl TempFiles {
    /// Disarms local deletion once the terminal write has been submitted.
    pub fn disarm(&mut self) {
        self.paths.clear();
    }
}

impl Drop for TempFiles {
    fn drop(&mut self) {
        for path in self.paths.drain(..) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Bound wire transaction ready for atomic submission to the terminal writer.
#[derive(Debug)]
pub struct KittyWire {
    /// Complete wire bytes wrapped in DEC 2026 synchronized output.
    pub bytes: Vec<u8>,
    /// Final Kitty image ID whose OK response acknowledges the transaction.
    pub ack_image: u32,
    /// If this transaction uploaded a full base frame, its bound image slot.
    pub full_image: Option<u32>,
    /// Bitmask of fixed tile indices uploaded by this transaction (empty on full frames).
    pub tiles_mask: TileMask,
    /// Pending temp files; call disarm() after output submission succeeds.
    pub temp_files: TempFiles,
}

#[derive(Debug)]
enum KittyPayload {
    DirectPng(String),
    TempRgba { path_b64: String, path: PathBuf },
}

impl KittyPayload {
    fn len(&self) -> usize {
        match self {
            Self::DirectPng(s) => s.len(),
            Self::TempRgba { path_b64, .. } => path_b64.len(),
        }
    }

    fn encode(
        rgba: &[u8],
        width: u32,
        height: u32,
        opaque: bool,
        transport: KittyTransport,
    ) -> Result<Self> {
        match transport {
            KittyTransport::TempFile => {
                let path = write_temp_file("frame", rgba)?;
                let path_b64 = STANDARD.encode(path.as_os_str().as_encoded_bytes());
                Ok(Self::TempRgba { path_b64, path })
            }
            KittyTransport::Direct => {
                let png = wire::png_region(rgba, width, height, opaque)?;
                Ok(Self::DirectPng(STANDARD.encode(&png)))
            }
        }
    }
}

impl Drop for KittyPayload {
    fn drop(&mut self) {
        if let Self::TempRgba { path, .. } = self
            && !path.as_os_str().is_empty()
        {
            let _ = fs::remove_file(&*path);
        }
    }
}

#[derive(Debug)]
struct EncodedTile {
    tile: wire::CellTile,
    payload: KittyPayload,
}

#[derive(Debug)]
enum KittyContent {
    Full {
        width: u32,
        height: u32,
        columns: u16,
        rows: u16,
        payload: KittyPayload,
    },
    Tiles {
        tiles: Vec<EncodedTile>,
    },
}

/// A complete, lossless snapshot independent of the terminal's image slots.
#[derive(Debug)]
#[non_exhaustive]
pub struct KittyFrame {
    token: FrameToken,
    content: KittyContent,
}

impl KittyFrame {
    /// Compresses actual GPU pixels using their captured terminal dimensions.
    pub fn encode(frame: &CandidateFrame, columns: u16, rows: u16) -> Result<Self> {
        Self::encode_with_options(
            frame,
            columns,
            rows,
            KittyTransport::Direct,
            false,
            &FrameDamage::Full,
        )
    }

    /// Encodes either incremental fixed-grid tiles or a full viewport frame
    /// using the negotiated Kitty transport medium.
    pub fn encode_with_options(
        frame: &CandidateFrame,
        columns: u16,
        rows: u16,
        transport: KittyTransport,
        same_viewport_flushed: bool,
        damage: &FrameDamage,
    ) -> Result<Self> {
        ensure!(
            columns > 0 && rows > 0,
            "terminal cell dimensions must be nonzero"
        );
        let (width, height) = wire::dimensions(frame)?;
        let opaque = frame.is_opaque();

        if same_viewport_flushed
            && opaque
            && let Some(dirty_tiles) =
                wire::dirty_fixed_tiles(width, height, columns, rows, damage, false)
        {
            let mut tiles = Vec::with_capacity(dirty_tiles.len());
            for tile in dirty_tiles {
                let patch = wire::crop_rgba(frame.pixels(), width, tile.rect)?;
                let payload = KittyPayload::encode(
                    &patch,
                    tile.rect.width,
                    tile.rect.height,
                    true,
                    transport,
                )?;
                tiles.push(EncodedTile { tile, payload });
            }
            return Ok(Self {
                token: frame.token.clone(),
                content: KittyContent::Tiles { tiles },
            });
        }

        let payload = KittyPayload::encode(frame.pixels(), width, height, opaque, transport)?;
        Ok(Self {
            token: frame.token.clone(),
            content: KittyContent::Full {
                width,
                height,
                columns,
                rows,
                payload,
            },
        })
    }

    /// The native frame identity, still awaiting the output receipt.
    pub fn token(&self) -> FrameToken {
        self.token.clone()
    }

    /// Whether this frame updates incremental tiles rather than the full viewport.
    pub fn is_tiled(&self) -> bool {
        matches!(self.content, KittyContent::Tiles { .. })
    }

    /// Encoded payload byte length before binding terminal placement commands.
    pub fn payload_len(&self) -> usize {
        match &self.content {
            KittyContent::Full { payload, .. } => payload.len(),
            KittyContent::Tiles { tiles } => tiles.iter().map(|t| t.payload.len()).sum(),
        }
    }

    /// Binds a full-frame transaction to the writer's current acknowledged slots.
    pub fn into_wire(self, image: u32, previous: Option<u32>) -> Result<Vec<u8>> {
        let mut tx =
            self.into_wire_transaction(image, previous, image.wrapping_add(100), TileMask::EMPTY)?;
        tx.temp_files.disarm();
        Ok(tx.bytes)
    }

    /// Binds either a full-frame or tiled transaction, clearing stale overlay
    /// tiles atomically inside the same synchronized update on full frames.
    pub fn into_wire_transaction(
        self,
        image: u32,
        previous: Option<u32>,
        tile_base: u32,
        clear_tiles: TileMask,
    ) -> Result<KittyWire> {
        ensure!(
            image != 0 && previous != Some(0) && previous != Some(image),
            "invalid Kitty image slots"
        );
        let mut wire = Vec::new();
        let mut temp_files = TempFiles::default();

        match self.content {
            KittyContent::Full {
                width,
                height,
                columns,
                rows,
                mut payload,
            } => {
                // Otty's bounded Kitty image storage does not reclaim old bytes when an
                // existing image ID is overwritten via a=T; free storage explicitly with
                // d=I before reusing a slot and after replacing the previous full frame.
                write!(wire, "\x1b[?2026h\x1b_Ga=d,d=I,i={image},q=2\x1b\\\x1b[H")?;
                append_kitty_image(
                    &mut wire,
                    &mut payload,
                    &mut temp_files,
                    width,
                    height,
                    image,
                    1,
                    columns,
                    rows,
                    0,
                )?;
                if let Some(old) = previous {
                    write!(wire, "\x1b_Ga=d,d=I,i={old},q=2\x1b\\")?;
                }
                append_delete_tiles(&mut wire, tile_base, clear_tiles)?;
                wire.extend_from_slice(b"\x1b[?2026l");
                Ok(KittyWire {
                    bytes: wire,
                    ack_image: image,
                    full_image: Some(image),
                    tiles_mask: TileMask::EMPTY,
                    temp_files,
                })
            }
            KittyContent::Tiles { mut tiles } => {
                ensure!(!tiles.is_empty(), "tiled Kitty frame has no tiles");
                wire.extend_from_slice(b"\x1b[?2026h");
                let last_idx = tiles.len() - 1;
                let mut ack_image = 0u32;
                let mut tiles_mask = TileMask::EMPTY;
                for (i, entry) in tiles.iter_mut().enumerate() {
                    let tile = entry.tile;
                    let tile_id = tile_base.wrapping_add(u32::from(tile.index)).max(1);
                    let quiet = if i == last_idx { 0 } else { 1 };
                    // Explicitly free prior tile storage before overwriting tile_id;
                    // otherwise repeated tile updates leak quota in Otty until LRU
                    // evicts the untouched z=1 base frame.
                    write!(
                        wire,
                        "\x1b_Ga=d,d=I,i={tile_id},q=2\x1b\\\x1b[{};{}H",
                        u32::from(tile.row) + 1,
                        u32::from(tile.col) + 1
                    )?;
                    append_kitty_image(
                        &mut wire,
                        &mut entry.payload,
                        &mut temp_files,
                        tile.rect.width,
                        tile.rect.height,
                        tile_id,
                        2,
                        tile.cols,
                        tile.rows,
                        quiet,
                    )?;
                    tiles_mask.insert(tile.index);
                    if i == last_idx {
                        ack_image = tile_id;
                    }
                }
                wire.extend_from_slice(b"\x1b[?2026l");
                Ok(KittyWire {
                    bytes: wire,
                    ack_image,
                    full_image: None,
                    tiles_mask,
                    temp_files,
                })
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn append_kitty_image(
    wire: &mut Vec<u8>,
    payload: &mut KittyPayload,
    temp_files: &mut TempFiles,
    width: u32,
    height: u32,
    image: u32,
    z_index: i32,
    columns: u16,
    rows: u16,
    quiet: u8,
) -> Result<()> {
    match payload {
        KittyPayload::TempRgba { path_b64, path } => {
            write!(
                wire,
                "\x1b_Ga=T,t=t,f=32,s={width},v={height},i={image},p=1,C=1,z={z_index},c={columns},r={rows},q={quiet};{path_b64}\x1b\\"
            )?;
            let owned = std::mem::take(path);
            if !owned.as_os_str().is_empty() {
                temp_files.paths.push(owned);
            }
        }
        KittyPayload::DirectPng(b64) => {
            let chunks = b64.len().div_ceil(CHUNK_BYTES).max(1);
            let first = format!(
                "\x1b_Ga=T,t=d,f=100,s={width},v={height},i={image},p=1,C=1,z={z_index},c={columns},r={rows},q={quiet},m={};",
                u8::from(chunks > 1)
            );
            let extra = first
                .len()
                .checked_add(b64.len())
                .and_then(|n| n.checked_add(2))
                .and_then(|n| (chunks - 1).checked_mul(9).and_then(|m| n.checked_add(m)))
                .ok_or_else(|| anyhow::anyhow!("terminal image wire size overflow"))?;
            wire.try_reserve(extra)?;
            for (index, chunk) in b64.as_bytes().chunks(CHUNK_BYTES).enumerate() {
                if index == 0 {
                    wire.extend_from_slice(first.as_bytes());
                } else {
                    wire.extend_from_slice(if index + 1 < chunks {
                        b"\x1b_Gm=1;"
                    } else {
                        b"\x1b_Gm=0;"
                    });
                }
                wire.extend_from_slice(chunk);
                wire.extend_from_slice(b"\x1b\\");
            }
        }
    }
    Ok(())
}

fn append_delete_tiles(wire: &mut Vec<u8>, tile_base: u32, mask: TileMask) -> Result<()> {
    for (word_idx, mut word) in mask.0.into_iter().enumerate() {
        let base_bit = (word_idx as u32) * 64;
        while word != 0 {
            let bit = word.trailing_zeros();
            word &= word - 1;
            let id = tile_base.wrapping_add(base_bit + bit).max(1);
            write!(wire, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
        }
    }
    Ok(())
}

fn write_temp_file(tag: &str, bytes: &[u8]) -> Result<PathBuf> {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    // The Kitty t=t specification requires "tty-graphics-protocol" in the temp filename
    // so the terminal validates and unlinks the file automatically after reading it.
    let path =
        std::env::temp_dir().join(format!("tty-graphics-protocol-maka-{tag}-{pid}-{seq}.raw"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(err) = file.write_all(bytes) {
        let _ = fs::remove_file(&path);
        return Err(err.into());
    }
    Ok(path)
}

/// Queries actual Kitty support without creating or displaying an image.
pub fn capability_query(nonce: u32) -> Result<Vec<u8>> {
    ensure!(nonce != 0, "the Kitty query nonce must be nonzero");
    Ok(format!("\x1b_Ga=q,t=d,f=32,s=1,v=1,i={nonce};AAAAAA==\x1b\\").into_bytes())
}

/// Queries whether the terminal can read local Kitty temp-file (t=t) payloads.
pub fn capability_query_temp_file(nonce: u32) -> Result<(Vec<u8>, TempFiles)> {
    ensure!(nonce != 0, "the Kitty query nonce must be nonzero");
    let path = write_temp_file("probe", &[0, 0, 0, 0])?;
    let b64 = STANDARD.encode(path.as_os_str().as_encoded_bytes());
    let query = format!("\x1b_Ga=q,t=t,f=32,s=1,v=1,i={nonce};{b64}\x1b\\").into_bytes();
    Ok((query, TempFiles { paths: vec![path] }))
}

/// Deletes only the caller's two owned image slots during terminal restoration.
pub fn cleanup(first: u32, second: u32) -> Result<Vec<u8>> {
    ensure!(
        first != 0 && second != 0 && first != second,
        "invalid Kitty image slots"
    );
    Ok(format!("\x1b_Ga=d,d=I,i={first},q=2\x1b\\\x1b_Ga=d,d=I,i={second},q=2\x1b\\").into_bytes())
}

/// Deletes the two base slots plus any active overlay tile slots during restoration.
pub fn cleanup_all(
    first: u32,
    second: u32,
    tile_base: u32,
    tiles_mask: TileMask,
) -> Result<Vec<u8>> {
    let mut bytes = cleanup(first, second)?;
    append_delete_tiles(&mut bytes, tile_base, tiles_mask)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: i32, height: i32) -> CandidateFrame {
        let mut seed = 177u32;
        let pixels = (0..width * height * 4)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        CandidateFrame {
            token: FrameToken {
                issuer: Some(std::sync::Arc::new(())),
                sequence: 1,
                viewport_generation: 1,
            },
            size: crate::size(crate::DevicePixels(width), crate::DevicePixels(height)),
            pixels: crate::PixelBuffer::owned(pixels),
            damage: crate::FrameDamage::Full,
            opaque: None,
        }
    }

    #[test]
    fn rgba_payload_survives_chunking_and_frees_superseded_slots() {
        let frame = frame(192, 192);
        let encoded = KittyFrame::encode(&frame, 120, 40).unwrap();
        assert_eq!(encoded.token(), frame.token());
        let bytes = encoded.into_wire(41, Some(73)).unwrap();
        let wire = std::str::from_utf8(&bytes)
            .unwrap()
            .strip_prefix("\x1b[?2026h\x1b_Ga=d,d=I,i=41,q=2\x1b\\\x1b[H")
            .unwrap()
            .strip_suffix("\x1b_Ga=d,d=I,i=73,q=2\x1b\\\x1b[?2026l")
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap();
        let packets: Vec<_> = wire.split("\x1b\\").collect();
        assert!(packets.len() > 1);
        let mut payload = String::new();
        for (index, packet) in packets.iter().enumerate() {
            let (control, chunk) = packet
                .strip_prefix("\x1b_G")
                .unwrap()
                .split_once(';')
                .unwrap();
            assert!(chunk.len() <= 4096);
            assert_eq!(chunk.len() % 4, 0);
            if index + 1 < packets.len() {
                assert_eq!(chunk.len(), 4096);
            }
            if index == 0 {
                assert_eq!(
                    control,
                    "a=T,t=d,f=100,s=192,v=192,i=41,p=1,C=1,z=1,c=120,r=40,q=0,m=1"
                );
            } else {
                assert_eq!(
                    control,
                    if index + 1 < packets.len() {
                        "m=1"
                    } else {
                        "m=0"
                    }
                );
            }
            payload.push_str(chunk);
        }
        let png = STANDARD.decode(payload).unwrap();
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (192, 192));
        assert_eq!(decoded.as_raw(), frame.pixels());
    }

    #[test]
    fn complete_frames_preserve_large_scenes_and_reject_previous_slot_reuse() {
        let small = frame(1, 1);
        for (image, previous) in [(41, Some(41)), (0, Some(41)), (41, Some(0))] {
            assert!(
                KittyFrame::encode(&small, 120, 40)
                    .unwrap()
                    .into_wire(image, previous)
                    .is_err()
            );
        }
        assert!(KittyFrame::encode(&small, 0, 40).is_err());
        assert!(KittyFrame::encode(&small, 120, 0).is_err());
        let first = KittyFrame::encode(&small, 120, 40)
            .unwrap()
            .into_wire(41, None)
            .unwrap();
        let first_payload = std::str::from_utf8(&first)
            .unwrap()
            .strip_prefix(
                "\x1b[?2026h\x1b_Ga=d,d=I,i=41,q=2\x1b\\\x1b[H\x1b_Ga=T,t=d,f=100,s=1,v=1,i=41,p=1,C=1,z=1,c=120,r=40,q=0,m=0;",
            )
            .unwrap()
            .strip_suffix("\x1b\\\x1b[?2026l")
            .unwrap();
        let png = STANDARD.decode(first_payload).unwrap();
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (1, 1));
        assert_eq!(decoded.as_raw(), small.pixels());
        let large = frame(1800, 1200);
        let encoded = KittyFrame::encode(&large, 120, 40).unwrap();
        assert_eq!(encoded.token(), large.token());
        let wire = encoded.into_wire(73, Some(41)).unwrap();
        assert!(wire.len() > 8 * 1024 * 1024);
        let payload: String = std::str::from_utf8(&wire)
            .unwrap()
            .strip_prefix("\x1b[?2026h\x1b_Ga=d,d=I,i=73,q=2\x1b\\\x1b[H")
            .unwrap()
            .strip_suffix("\x1b\\\x1b_Ga=d,d=I,i=41,q=2\x1b\\\x1b[?2026l")
            .unwrap()
            .split("\x1b\\")
            .map(|packet| packet.split_once(';').unwrap().1)
            .collect();
        let png = STANDARD.decode(payload).unwrap();
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (1800, 1200));
        assert_eq!(decoded.as_raw(), large.pixels());
        assert!(capability_query(0).is_err());
        assert_eq!(
            capability_query(99).unwrap(),
            b"\x1b_Ga=q,t=d,f=32,s=1,v=1,i=99;AAAAAA==\x1b\\"
        );
        assert_eq!(
            cleanup(41, 73).unwrap(),
            b"\x1b_Ga=d,d=I,i=41,q=2\x1b\\\x1b_Ga=d,d=I,i=73,q=2\x1b\\"
        );
        assert!(cleanup(0, 73).is_err());
        assert!(cleanup(41, 0).is_err());
        assert!(cleanup(41, 41).is_err());
    }

    #[test]
    fn temp_file_and_tiled_kitty_transactions_manage_slots_and_cleanup() {
        let mut f = frame(160, 160);
        for px in f.pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        // Full frame over TempFile creates a raw RGBA temp file and unlinks it if dropped undisarmed.
        let encoded = KittyFrame::encode_with_options(
            &f,
            16,
            16,
            KittyTransport::TempFile,
            false,
            &FrameDamage::Full,
        )
        .unwrap();
        assert!(!encoded.is_tiled());
        let tx = encoded
            .into_wire_transaction(41, None, 100, TileMask::EMPTY)
            .unwrap();
        let wire_str = std::str::from_utf8(&tx.bytes).unwrap();
        assert!(wire_str.contains("a=T,t=t,f=32,s=160,v=160,i=41,p=1,C=1,z=1,c=16,r=16,q=0;"));
        let b64 = wire_str
            .split_once("q=0;")
            .unwrap()
            .1
            .split_once("\x1b\\")
            .unwrap()
            .0;
        let path = PathBuf::from(String::from_utf8(STANDARD.decode(b64).unwrap()).unwrap());
        assert!(path.exists());
        assert_eq!(fs::read(&path).unwrap(), f.pixels());
        drop(tx);
        assert!(!path.exists(), "undisarmed TempFiles must unlink on drop");

        // Incremental dirty rect produces z=2 overlay tiles with q=0 only on the last tile.
        let damage = FrameDamage::Rects(vec![crate::PixelRect::new(0, 0, 20, 10)]);
        let tiled =
            KittyFrame::encode_with_options(&f, 16, 16, KittyTransport::Direct, true, &damage)
                .unwrap();
        assert!(tiled.is_tiled());
        let tiled_tx = tiled
            .into_wire_transaction(73, Some(41), 100, TileMask::EMPTY)
            .unwrap();
        assert!(tiled_tx.full_image.is_none());
        assert!(!tiled_tx.tiles_mask.is_empty());
        let tiled_str = std::str::from_utf8(&tiled_tx.bytes).unwrap();
        assert!(tiled_str.contains("\x1b_Ga=d,d=I,i=100,q=2\x1b\\"));
        assert!(tiled_str.contains("z=2"));
        assert!(tiled_str.contains("q=0"));

        // Subsequent full frame atomically deletes previously active tiles in clear_tiles.
        let full_clear = KittyFrame::encode_with_options(
            &f,
            16,
            16,
            KittyTransport::Direct,
            true,
            &FrameDamage::Full,
        )
        .unwrap()
        .into_wire_transaction(73, Some(41), 100, tiled_tx.tiles_mask)
        .unwrap();
        let full_str = std::str::from_utf8(&full_clear.bytes).unwrap();
        assert!(full_str.contains("\x1b_Ga=d,d=I,i=100,q=2\x1b\\"));

        // Temp-file probe cleans up when dropped undisarmed and cleanup_all deletes active tiles.
        let (query_bytes, query_guard) = capability_query_temp_file(98).unwrap();
        assert!(
            std::str::from_utf8(&query_bytes)
                .unwrap()
                .contains("a=q,t=t,f=32,s=1,v=1,i=98;")
        );
        drop(query_guard);
        let cleanup_bytes = cleanup_all(41, 73, 100, tiled_tx.tiles_mask).unwrap();
        let cleanup_str = std::str::from_utf8(&cleanup_bytes).unwrap();
        assert!(cleanup_str.contains("i=41,q=2"));
        assert!(cleanup_str.contains("i=73,q=2"));
        assert!(cleanup_str.contains("i=100,q=2"));
    }

    #[test]
    fn repeated_tile_and_full_overwrites_stay_bounded_under_strict_quota() {
        // Model Otty's per-pane LRU quota, which only reclaims storage on explicit d=I.
        const QUOTA_BYTES: usize = 4 * 1024 * 1024;
        const FULL_BYTES: usize = 640 * 480 * 4;
        const TILE_BYTES: usize = 80 * 30 * 4;
        let mut storage: Vec<(u32, usize)> = Vec::new();
        let mut used_bytes = 0usize;

        let apply_wire = |wire: &[u8], storage: &mut Vec<(u32, usize)>, used: &mut usize| {
            let text = std::str::from_utf8(wire).unwrap();
            for chunk in text.split("\x1b_G").skip(1) {
                let apc = chunk.split_once("\x1b\\").unwrap().0;
                let header = apc.split_once(';').map_or(apc, |(h, _)| h);
                let mut action = None;
                let mut delete_kind = None;
                let mut quiet = None;
                let mut id = None;
                let mut width = 0usize;
                let mut height = 0usize;
                for kv in header.split(',') {
                    if let Some((k, v)) = kv.split_once('=') {
                        match k {
                            "a" => action = Some(v),
                            "d" => delete_kind = Some(v),
                            "q" => quiet = Some(v),
                            "i" => id = v.parse::<u32>().ok(),
                            "s" => width = v.parse::<usize>().unwrap_or(0),
                            "v" => height = v.parse::<usize>().unwrap_or(0),
                            _ => {}
                        }
                    }
                }
                match (action, delete_kind, id) {
                    (Some("d"), Some("I"), Some(target)) => {
                        let before = storage.len();
                        storage.retain(|&(img_id, bytes)| {
                            if img_id == target {
                                *used -= bytes;
                                false
                            } else {
                                true
                            }
                        });
                        if storage.len() == before {
                            assert_eq!(
                                quiet,
                                Some("2"),
                                "deleting a nonexistent image id {target} must suppress ENOENT with q=2"
                            );
                        }
                    }
                    (Some("T"), _, Some(target)) => {
                        let bytes = width * height * 4;
                        storage.push((target, bytes));
                        *used += bytes;
                        while *used > QUOTA_BYTES {
                            let (_, evicted) = storage.remove(0);
                            *used -= evicted;
                        }
                    }
                    _ => {}
                }
            }
        };

        let mut f = frame(640, 480);
        for px in f.pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let full = KittyFrame::encode_with_options(
            &f,
            80,
            32,
            KittyTransport::TempFile,
            false,
            &FrameDamage::Full,
        )
        .unwrap()
        .into_wire_transaction(41, None, 100, TileMask::EMPTY)
        .unwrap();
        apply_wire(&full.bytes, &mut storage, &mut used_bytes);
        drop(full);
        assert_eq!(storage, [(41, FULL_BYTES)]);
        assert_eq!(used_bytes, FULL_BYTES);

        let damage = FrameDamage::Rects(vec![crate::PixelRect::new(0, 0, 80, 30)]);
        let mut active_tiles = TileMask::EMPTY;
        for _ in 0..400 {
            let tx = KittyFrame::encode_with_options(
                &f,
                80,
                32,
                KittyTransport::TempFile,
                true,
                &damage,
            )
            .unwrap()
            .into_wire_transaction(73, Some(41), 100, active_tiles)
            .unwrap();
            apply_wire(&tx.bytes, &mut storage, &mut used_bytes);
            active_tiles.merge(tx.tiles_mask);
            drop(tx);
            assert_eq!(storage, [(41, FULL_BYTES), (100, TILE_BYTES)]);
            assert_eq!(used_bytes, FULL_BYTES + TILE_BYTES);
        }

        let mut current = 41u32;
        for _ in 0..10 {
            let next = if current == 41 { 73 } else { 41 };
            let tx = KittyFrame::encode_with_options(
                &f,
                80,
                32,
                KittyTransport::TempFile,
                true,
                &FrameDamage::Full,
            )
            .unwrap()
            .into_wire_transaction(next, Some(current), 100, active_tiles)
            .unwrap();
            apply_wire(&tx.bytes, &mut storage, &mut used_bytes);
            active_tiles = TileMask::EMPTY;
            current = next;
            drop(tx);
            assert_eq!(storage, [(current, FULL_BYTES)]);
            assert_eq!(used_bytes, FULL_BYTES);
        }
    }
}
