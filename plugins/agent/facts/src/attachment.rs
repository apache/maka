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

use serde::{Deserialize, Serialize};

pub const ATTACHMENT_RESOURCE_PREFIX: &str = "maka://runtime/attachments/";
/// Representation threshold for external agents (not an admission limit):
/// small UTF-8 text/JSON attachments up to 64 KiB stay inline in the prompt
/// so the agent avoids an extra read round-trip, while larger text payloads
/// materialize as read-only local files to keep CLI/JSON-RPC frames bounded.
pub const MAX_INLINE_EXTERNAL_TEXT_BYTES: usize = 64 * 1024;

pub fn native_image_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

/// Produce a single-component, cross-platform safe filename while preserving
/// the original extension so external agents and tools recognize media types.
pub fn sanitize_attachment_filename(name: &str) -> String {
    const MAX_BYTES: usize = 120;
    const MAX_EXT_BYTES: usize = 16;

    let leaf = name
        .rsplit(['/', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or("");
    let cleaned: String = leaf
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim_end_matches([' ', '.']);
    if trimmed.is_empty() || trimmed.chars().all(|ch| ch == '.' || ch == ' ') {
        return "attachment".to_owned();
    }
    let mut safe = if trimmed.len() <= MAX_BYTES {
        trimmed.to_owned()
    } else {
        let ext = trimmed
            .rsplit_once('.')
            .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty() && ext.len() < MAX_EXT_BYTES)
            .map(|(_, ext)| ext);
        if let Some(ext) = ext {
            let suffix_len = ext.len() + 1;
            let stem_budget = MAX_BYTES.saturating_sub(suffix_len);
            let stem = truncate_utf8(trimmed, stem_budget).trim_end_matches([' ', '.']);
            if stem.is_empty() {
                format!("attachment.{ext}")
            } else {
                format!("{stem}.{ext}")
            }
        } else {
            let stem = truncate_utf8(trimmed, MAX_BYTES).trim_end_matches([' ', '.']);
            if stem.is_empty() {
                "attachment".to_owned()
            } else {
                stem.to_owned()
            }
        }
    };
    if is_windows_reserved_name(&safe) {
        safe.insert(0, '_');
    }
    safe
}

fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn normalize_media_mime(mime: &str) -> String {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "audio/x-wav" | "audio/wave" => "audio/wav".to_owned(),
        "audio/mp3" => "audio/mpeg".to_owned(),
        "audio/x-m4a" | "audio/m4a" => "audio/mp4".to_owned(),
        "audio/x-flac" => "audio/flac".to_owned(),
        "audio/x-aiff" => "audio/aiff".to_owned(),
        "video/x-m4v" => "video/mp4".to_owned(),
        _ => base,
    }
}

pub fn is_already_compressed_media_mime(mime: &str) -> bool {
    let normalized = normalize_media_mime(mime);
    normalized.starts_with("video/")
        || matches!(
            normalized.as_str(),
            "image/jpeg"
                | "image/png"
                | "image/gif"
                | "image/webp"
                | "image/avif"
                | "audio/mpeg"
                | "audio/mp4"
                | "audio/aac"
                | "audio/ogg"
                | "audio/flac"
                | "audio/webm"
        )
}

pub fn is_native_media_mime(mime: &str) -> bool {
    let normalized = normalize_media_mime(mime);
    native_image_extension(&normalized).is_some()
        || normalized.starts_with("audio/")
        || normalized.starts_with("video/")
}

/// Media signatures are fixed-offset or container-prefixed; PDF permits a bounded leading preamble.
pub fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.len() >= 12 {
        match &bytes[8..12] {
            b"WEBP" => return Some("image/webp"),
            b"WAVE" => return Some("audio/wav"),
            b"AVI " => return Some("video/x-msvideo"),
            _ => {}
        }
    }
    if bytes.starts_with(b"fLaC") {
        return Some("audio/flac");
    }
    if bytes.starts_with(b"OggS") {
        return Some(sniff_ogg_mime(bytes));
    }
    if bytes.starts_with(b"FORM") && bytes.len() >= 12 && matches!(&bytes[8..12], b"AIFF" | b"AIFC")
    {
        return Some("audio/aiff");
    }
    if bytes.starts_with(b"FLV\x01") && bytes.len() >= 9 {
        return Some("video/x-flv");
    }
    if let Some(mime) = sniff_isobmff(bytes) {
        return Some(mime);
    }
    if let Some(mime) = sniff_ebml(bytes) {
        return Some(mime);
    }
    if is_valid_id3_mp3(bytes) || is_valid_mpeg_audio_frame(bytes) {
        return Some("audio/mpeg");
    }
    if is_valid_adts_aac(bytes) {
        return Some("audio/aac");
    }
    bytes[..bytes.len().min(1024)]
        .windows(5)
        .any(|window| window == b"%PDF-")
        .then_some("application/pdf")
}

/// Probe media MIME using bounded range reads when container track metadata sits past the header
/// (for example non-faststart MP4/M4A files whose `moov` box follows `mdat`).
pub fn probe_media_mime<F>(len: u64, mut read_at: F) -> std::io::Result<Option<&'static str>>
where
    F: FnMut(u64, usize) -> std::io::Result<Vec<u8>>,
{
    if len == 0 {
        return Ok(None);
    }
    let head = read_at(0, usize::try_from(len.min(64 * 1024)).unwrap_or(64 * 1024))?;
    let Some(initial) = sniff_mime(&head) else {
        return Ok(None);
    };
    if matches!(initial, "video/mp4" | "audio/mp4" | "video/quicktime")
        && head.len() >= 12
        && &head[4..8] == b"ftyp"
        && let Some(refined) = probe_isobmff_tracks(len, &head, &mut read_at)?
    {
        return Ok(Some(refined));
    }
    Ok(Some(initial))
}

fn sniff_ogg_mime(bytes: &[u8]) -> &'static str {
    let window = &bytes[..bytes.len().min(4096)];
    if window.windows(7).any(|w| w == b"\x80theora")
        || window.windows(8).any(|w| w == b"fishead\0")
        || window.windows(4).any(|w| w == b"BBCD")
        || window.windows(8).any(|w| w == b"KW-DIRAC")
    {
        "video/ogg"
    } else {
        "audio/ogg"
    }
}

fn sniff_isobmff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    let raw_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let (box_size, header_end) = if raw_size == 1 {
        if bytes.len() < 24 {
            return None;
        }
        let ext = u64::from_be_bytes(bytes[8..16].try_into().ok()?);
        let sz = usize::try_from(ext).ok()?;
        (sz, 16)
    } else {
        (raw_size, 8)
    };
    if box_size < header_end + 8 {
        return None;
    }
    let major = bytes.get(header_end..header_end + 4)?;
    let avail_end = box_size.min(bytes.len());
    let compat_slice = bytes.get(header_end + 8..avail_end).unwrap_or(&[]);
    let has_brand = |target: &[u8; 4]| {
        major == target
            || compat_slice
                .as_chunks::<4>()
                .0
                .iter()
                .any(|brand| brand == target)
    };
    // AVIF and HEIC share the ISO BMFF ftyp header; classify AVIF explicitly and never fall
    // through into video/mp4 for still-image brands.
    if has_brand(b"avif") || has_brand(b"avis") {
        return Some("image/avif");
    }
    if has_brand(b"heic")
        || has_brand(b"heix")
        || has_brand(b"hevc")
        || has_brand(b"hevx")
        || has_brand(b"mif1")
        || has_brand(b"msf1")
    {
        return None;
    }
    if matches!(major, b"M4A " | b"M4B " | b"F4A ") {
        return Some("audio/mp4");
    }
    if major == b"qt  " {
        return Some("video/quicktime");
    }
    if major.starts_with(b"3gp") || major.starts_with(b"3g2") {
        return Some("video/3gpp");
    }
    if matches!(
        major,
        b"isom"
            | b"iso2"
            | b"iso5"
            | b"iso6"
            | b"mp41"
            | b"mp42"
            | b"avc1"
            | b"M4V "
            | b"f4v "
            | b"mp71"
            | b"dash"
    ) {
        if let Some((has_video, has_audio)) = scan_isobmff_hdlr(bytes) {
            if has_video {
                return Some("video/mp4");
            }
            if has_audio {
                return Some("audio/mp4");
            }
        }
        if has_brand(b"M4A ") || has_brand(b"M4B ") {
            return Some("audio/mp4");
        }
        return Some("video/mp4");
    }
    None
}

fn scan_isobmff_hdlr(buf: &[u8]) -> Option<(bool, bool)> {
    let mut has_video = false;
    let mut has_audio = false;
    let mut i = 0;
    while i + 16 <= buf.len() {
        if &buf[i..i + 4] == b"hdlr" {
            // FullBox: 4-byte version/flags + 4-byte pre_defined + 4-byte handler_type
            let handler = &buf[i + 12..i + 16];
            if handler == b"vide" {
                has_video = true;
            } else if handler == b"soun" {
                has_audio = true;
            }
            i += 16;
        } else {
            i += 1;
        }
    }
    (has_video || has_audio).then_some((has_video, has_audio))
}

fn read_box_header<F>(
    offset: u64,
    parent_end: u64,
    head: &[u8],
    read_at: &mut F,
) -> std::io::Result<Option<([u8; 4], u64, u64)>>
where
    F: FnMut(u64, usize) -> std::io::Result<Vec<u8>>,
{
    if offset + 8 > parent_end {
        return Ok(None);
    }
    let hdr = if offset + 16 <= head.len() as u64 {
        head[offset as usize..(offset as usize + 16).min(head.len())].to_vec()
    } else {
        read_at(offset, 16)?
    };
    if hdr.len() < 8 {
        return Ok(None);
    }
    let raw_size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
    let box_type: [u8; 4] = hdr[4..8].try_into().unwrap();
    let (box_size, header_len) = match raw_size {
        0 => (parent_end - offset, 8u64),
        1 => {
            if hdr.len() < 16 {
                return Ok(None);
            }
            (u64::from_be_bytes(hdr[8..16].try_into().unwrap()), 16u64)
        }
        n if n < 8 => return Ok(None),
        n => (n, 8u64),
    };
    if box_size < header_len || offset.saturating_add(box_size) > parent_end {
        return Ok(None);
    }
    Ok(Some((box_type, box_size, header_len)))
}

fn probe_moov_tracks<F>(
    moov_body_start: u64,
    moov_end: u64,
    head: &[u8],
    read_at: &mut F,
) -> std::io::Result<(bool, bool)>
where
    F: FnMut(u64, usize) -> std::io::Result<Vec<u8>>,
{
    let mut has_video = false;
    let mut has_audio = false;
    let mut off = moov_body_start;
    for _ in 0..128 {
        let Some((btype, bsize, hlen)) = read_box_header(off, moov_end, head, read_at)? else {
            break;
        };
        let child_end = off + bsize;
        if &btype == b"trak" {
            let mut toff = off + hlen;
            for _ in 0..64 {
                let Some((ttype, tsize, thlen)) = read_box_header(toff, child_end, head, read_at)?
                else {
                    break;
                };
                let t_end = toff + tsize;
                if &ttype == b"mdia" {
                    let mut moff = toff + thlen;
                    for _ in 0..64 {
                        let Some((mtype, msize, mhlen)) =
                            read_box_header(moff, t_end, head, read_at)?
                        else {
                            break;
                        };
                        if &mtype == b"hdlr" && msize >= mhlen + 12 {
                            let payload_off = moff + mhlen;
                            let hdlr = if payload_off + 12 <= head.len() as u64 {
                                head[payload_off as usize..payload_off as usize + 12].to_vec()
                            } else {
                                read_at(payload_off, 12)?
                            };
                            if hdlr.len() >= 12 {
                                match &hdlr[8..12] {
                                    b"vide" => has_video = true,
                                    b"soun" => has_audio = true,
                                    _ => {}
                                }
                            }
                            break;
                        }
                        moff += msize;
                    }
                    break;
                }
                toff += tsize;
            }
            if has_video {
                break;
            }
        }
        off = child_end;
    }
    Ok((has_video, has_audio))
}

fn probe_isobmff_tracks<F>(
    len: u64,
    head: &[u8],
    read_at: &mut F,
) -> std::io::Result<Option<&'static str>>
where
    F: FnMut(u64, usize) -> std::io::Result<Vec<u8>>,
{
    let video_mime = if head.len() >= 12 && &head[8..12] == b"qt  " {
        "video/quicktime"
    } else {
        "video/mp4"
    };
    let mut offset = 0u64;
    for _ in 0..64 {
        let Some((box_type, box_size, header_len)) = read_box_header(offset, len, head, read_at)?
        else {
            break;
        };
        if &box_type == b"moov" {
            let moov_end = offset + box_size;
            let (mut has_video, mut has_audio) =
                probe_moov_tracks(offset + header_len, moov_end, head, read_at)?;
            if !has_video && !has_audio {
                let moov_read = usize::try_from(box_size.min(512 * 1024)).unwrap_or(512 * 1024);
                let moov = if offset + moov_read as u64 <= head.len() as u64 {
                    head[offset as usize..offset as usize + moov_read].to_vec()
                } else {
                    read_at(offset, moov_read)?
                };
                if let Some((v, a)) = scan_isobmff_hdlr(&moov) {
                    has_video = v;
                    has_audio = a;
                }
            }
            if has_video {
                return Ok(Some(video_mime));
            }
            if has_audio {
                return Ok(Some("audio/mp4"));
            }
            break;
        }
        offset += box_size;
    }
    if let Some((has_video, has_audio)) = scan_isobmff_hdlr(head) {
        if has_video {
            return Ok(Some(video_mime));
        }
        if has_audio {
            return Ok(Some("audio/mp4"));
        }
    }
    Ok(None)
}

fn sniff_ebml(bytes: &[u8]) -> Option<&'static str> {
    if !bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return None;
    }
    let header_window = &bytes[..bytes.len().min(128)];
    let mut is_webm = false;
    let mut is_matroska = false;
    // EBML DocType element ID is 0x42 0x82 followed by VINT length and ASCII payload.
    for i in 0..header_window.len().saturating_sub(4) {
        if header_window[i] == 0x42 && header_window[i + 1] == 0x82 {
            let size_byte = header_window[i + 2];
            if size_byte & 0x80 != 0 {
                let len = (size_byte & 0x7F) as usize;
                if let Some(doc) = header_window.get(i + 3..i + 3 + len) {
                    if doc == b"webm" {
                        is_webm = true;
                        break;
                    }
                    if doc == b"matroska" {
                        is_matroska = true;
                        break;
                    }
                }
            }
        }
    }
    if !is_webm && !is_matroska {
        return None;
    }
    let (has_video, has_audio) = scan_ebml_track_types(&bytes[..bytes.len().min(64 * 1024)]);
    let audio_only = !has_video && has_audio;
    Some(match (is_webm, audio_only) {
        (true, true) => "audio/webm",
        (true, false) => "video/webm",
        (false, true) => "audio/x-matroska",
        (false, false) => "video/x-matroska",
    })
}

fn parse_ebml_vint(bytes: &[u8]) -> Option<(usize, Option<usize>)> {
    let first = *bytes.first()?;
    if first == 0 {
        return None;
    }
    let width = first.leading_zeros() as usize + 1;
    if width > 8 || bytes.len() < width {
        return None;
    }
    let mask = 0xFFu8.checked_shr(width as u32).unwrap_or(0);
    let mut val = (first & mask) as u64;
    let mut all_ones = (first & mask) == mask;
    for &b in &bytes[1..width] {
        val = (val << 8) | u64::from(b);
        all_ones &= b == 0xFF;
    }
    let size = if all_ones {
        None
    } else {
        usize::try_from(val).ok()
    };
    Some((width, size))
}

fn scan_ebml_track_types(buf: &[u8]) -> (bool, bool) {
    // EBML Tracks element ID: 0x16 0x54 0xAE 0x6B; Cluster ID: 0x1F 0x43 0xB6 0x75;
    // TrackType element ID: 0x83, 1-byte VINT 0x81, value 1=video / 2=audio.
    let Some(pos) = buf.windows(4).position(|w| w == [0x16, 0x54, 0xAE, 0x6B]) else {
        return (false, false);
    };
    let after_id = &buf[pos + 4..];
    let mut tracks = match parse_ebml_vint(after_id) {
        Some((vint_len, Some(size))) => {
            let end = vint_len.saturating_add(size).min(after_id.len());
            &after_id[vint_len..end]
        }
        Some((vint_len, None)) => &after_id[vint_len..],
        None => after_id,
    };
    if let Some(cluster_pos) = tracks
        .windows(4)
        .position(|w| w == [0x1F, 0x43, 0xB6, 0x75])
    {
        tracks = &tracks[..cluster_pos];
    }
    let mut has_video = false;
    let mut has_audio = false;
    for w in tracks.windows(3) {
        if w[0] == 0x83 && w[1] == 0x81 {
            match w[2] {
                1 => has_video = true,
                2 => has_audio = true,
                _ => {}
            }
        }
    }
    (has_video, has_audio)
}

fn is_valid_id3_mp3(bytes: &[u8]) -> bool {
    bytes.len() >= 10
        && &bytes[0..3] == b"ID3"
        && matches!(bytes[3], 2..=4)
        && bytes[4] != 0xFF
        && (bytes[6] | bytes[7] | bytes[8] | bytes[9]) & 0x80 == 0
}

fn mpeg_frame_len(hdr: &[u8]) -> Option<usize> {
    if hdr.len() < 4 || hdr[0] != 0xFF || (hdr[1] & 0xE0) != 0xE0 {
        return None;
    }
    let version = (hdr[1] >> 3) & 0x03;
    let layer = (hdr[1] >> 1) & 0x03;
    let bitrate_idx = ((hdr[2] >> 4) & 0x0F) as usize;
    let sample_idx = ((hdr[2] >> 2) & 0x03) as usize;
    let padding = ((hdr[2] >> 1) & 0x01) as usize;
    if version == 1 || layer != 1 || bitrate_idx == 0 || bitrate_idx == 15 || sample_idx == 3 {
        return None;
    }
    const BITRATES_V1_L3: [usize; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const BITRATES_V2_L3: [usize; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];
    const SAMPLES_V1: [usize; 3] = [44100, 48000, 32000];
    const SAMPLES_V2: [usize; 3] = [22050, 24000, 16000];
    const SAMPLES_V25: [usize; 3] = [11025, 12000, 8000];
    let (bitrate, sample_rate, coef) = match version {
        3 => (
            BITRATES_V1_L3[bitrate_idx] * 1000,
            SAMPLES_V1[sample_idx],
            144,
        ),
        2 => (
            BITRATES_V2_L3[bitrate_idx] * 1000,
            SAMPLES_V2[sample_idx],
            72,
        ),
        0 => (
            BITRATES_V2_L3[bitrate_idx] * 1000,
            SAMPLES_V25[sample_idx],
            72,
        ),
        _ => return None,
    };
    let len = (coef * bitrate) / sample_rate + padding;
    (len >= 4).then_some(len)
}

fn is_valid_mpeg_audio_frame(bytes: &[u8]) -> bool {
    let Some(frame_len) = mpeg_frame_len(bytes) else {
        return false;
    };
    if bytes.len() >= frame_len + 4 {
        mpeg_frame_len(&bytes[frame_len..]).is_some()
    } else {
        bytes.len() == frame_len
    }
}

fn adts_frame_len(hdr: &[u8]) -> Option<usize> {
    if hdr.len() < 7 || hdr[0] != 0xFF || (hdr[1] & 0xF6) != 0xF0 {
        return None;
    }
    let sample_idx = (hdr[2] >> 2) & 0x0F;
    if sample_idx >= 13 {
        return None;
    }
    let frame_len = (((hdr[3] & 0x03) as usize) << 11)
        | ((hdr[4] as usize) << 3)
        | (((hdr[5] >> 5) & 0x07) as usize);
    (frame_len >= 7).then_some(frame_len)
}

fn is_valid_adts_aac(bytes: &[u8]) -> bool {
    let Some(frame_len) = adts_frame_len(bytes) else {
        return false;
    };
    if bytes.len() >= frame_len + 7 {
        adts_frame_len(&bytes[frame_len..]).is_some()
    } else {
        bytes.len() == frame_len
    }
}

pub fn sniff_binary_mime(bytes: &[u8]) -> Option<&'static str> {
    if let Some(mime) = sniff_mime(bytes) {
        return Some(mime);
    }
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
    let text = text.trim_start_matches(js_whitespace).to_ascii_lowercase();
    let svg = |text: &str| {
        text.strip_prefix("<svg")
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| c == '>' || js_whitespace(c))
    };
    (svg(&text)
        || (text.starts_with("<?xml") && text.match_indices("<svg").any(|(i, _)| svg(&text[i..]))))
    .then_some("image/svg+xml")
}
fn js_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

impl AttachmentKind {
    pub fn from_metadata(mime_type: &str, name: &str) -> Self {
        let mime = normalize_media_mime(mime_type);
        if mime.starts_with("image/") {
            return Self::Image;
        }
        if mime.starts_with("audio/") {
            return Self::Audio;
        }
        if mime.starts_with("video/") {
            return Self::Video;
        }
        if mime == "application/pdf" {
            return Self::Pdf;
        }
        let name = name.to_lowercase();
        match name.rsplit_once('.').map(|(_, extension)| extension) {
            Some("docx" | "doc" | "xlsx" | "xls" | "pptx" | "ppt") => Self::Doc,
            Some(
                "c" | "cc" | "cpp" | "cs" | "css" | "go" | "h" | "hpp" | "java" | "js" | "json"
                | "jsx" | "kt" | "mjs" | "cjs" | "php" | "py" | "rb" | "rs" | "sh" | "sql"
                | "svelte" | "swift" | "ts" | "tsx" | "vue" | "yaml" | "yml" | "zsh",
            ) => Self::Code,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentRef {
    pub kind: AttachmentKind,
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
    #[serde(rename = "ref")]
    pub storage_ref: StorageRef,
}

impl AttachmentRef {
    pub fn text_bytes(&self) -> usize {
        let (scope, locator) = match &self.storage_ref {
            StorageRef::SessionFile {
                session_id,
                relative_path,
            } => (session_id.as_str(), relative_path.as_str()),
            StorageRef::WorkspaceFile { relative_path } => ("", relative_path.as_str()),
            StorageRef::ExternalFile { absolute_path } => ("", absolute_path.as_str()),
            StorageRef::SessionContext { session_id, ref_id } => {
                (session_id.as_str(), ref_id.as_str())
            }
        };
        [self.name.as_str(), self.mime_type.as_str(), scope, locator]
            .into_iter()
            .fold(0usize, |bytes, text| bytes.saturating_add(text.len()))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    Audio,
    Video,
    Pdf,
    Doc,
    Code,
    Other,
}
/// Canonical references; client admission must reject host-owned Session context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum StorageRef {
    SessionContext {
        session_id: String,
        ref_id: String,
    },
    SessionFile {
        session_id: String,
        relative_path: String,
    },
    WorkspaceFile {
        relative_path: String,
    },
    ExternalFile {
        absolute_path: String,
    },
}

impl StorageRef {
    /// The execution supplies Session authority; the opaque URI never does.
    pub fn resource_ref(&self) -> Option<String> {
        match self {
            Self::SessionFile { relative_path, .. }
                if crate::interaction::entity_id(relative_path).is_ok() =>
            {
                Some(format!("{ATTACHMENT_RESOURCE_PREFIX}{relative_path}"))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::InputModalities;

    fn box_atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let len = (8 + payload.len()) as u32;
        let mut out = len.to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn sniff_mime_matrix_covers_audio_video_and_images() {
        assert_eq!(
            sniff_mime(b"RIFF\x24\x00\x00\x00WAVEfmt "),
            Some("audio/wav")
        );
        assert_eq!(
            sniff_mime(b"RIFF\x24\x00\x00\x00AVI LIST"),
            Some("video/x-msvideo")
        );
        assert_eq!(sniff_mime(b"fLaC\x00\x00\x00\x22"), Some("audio/flac"));
        assert_eq!(sniff_mime(b"FORM\x00\x00\x00\x20AIFF"), Some("audio/aiff"));
        assert_eq!(
            sniff_mime(b"FLV\x01\x05\x00\x00\x00\x09"),
            Some("video/x-flv")
        );
        assert_eq!(
            sniff_mime(b"OggS\x00\x02\x00\x00\x00\x00OpusHead"),
            Some("audio/ogg")
        );
        assert_eq!(
            sniff_mime(b"OggS\x00\x02\x00\x00\x00\x00\x80theora"),
            Some("video/ogg")
        );
        assert_eq!(
            sniff_mime(b"ID3\x03\x00\x00\x00\x00\x00\x0a"),
            Some("audio/mpeg")
        );

        // Valid MPEG1 Layer3 128kbps 44.1kHz frame (417 bytes) repeated twice
        let mut mp3 = vec![0u8; 417 * 2];
        mp3[0..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        mp3[417..421].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        assert_eq!(sniff_mime(&mp3), Some("audio/mpeg"));

        // Valid ADTS AAC frame (14 bytes) repeated twice
        let mut aac = vec![0u8; 28];
        aac[0..7].copy_from_slice(&[0xFF, 0xF1, 0x50, 0x80, 0x01, 0xC0, 0xFC]);
        aac[14..21].copy_from_slice(&[0xFF, 0xF1, 0x50, 0x80, 0x01, 0xC0, 0xFC]);
        assert_eq!(sniff_mime(&aac), Some("audio/aac"));

        // ISO BMFF brands
        assert_eq!(
            sniff_mime(&box_atom(b"ftyp", b"avif\x00\x00\x00\x00")),
            Some("image/avif")
        );
        // HEIC must not fall through into video/mp4
        assert_eq!(
            sniff_mime(&box_atom(b"ftyp", b"heic\x00\x00\x00\x00")),
            None
        );
        assert_eq!(
            sniff_mime(&box_atom(b"ftyp", b"M4A \x00\x00\x00\x00")),
            Some("audio/mp4")
        );
        assert_eq!(
            sniff_mime(&box_atom(b"ftyp", b"qt  \x00\x00\x00\x00")),
            Some("video/quicktime")
        );
        assert_eq!(
            sniff_mime(&box_atom(b"ftyp", b"3gp4\x00\x00\x00\x00")),
            Some("video/3gpp")
        );

        // ISO BMFF mp42 with sound-only hdlr vs video hdlr
        let mut hdlr_soun = vec![0u8; 8];
        hdlr_soun.extend_from_slice(b"soun");
        let mut mp4_audio = box_atom(b"ftyp", b"mp42\x00\x00\x00\x00");
        mp4_audio.extend(box_atom(b"moov", &box_atom(b"hdlr", &hdlr_soun)));
        assert_eq!(sniff_mime(&mp4_audio), Some("audio/mp4"));

        let mut hdlr_vide = vec![0u8; 8];
        hdlr_vide.extend_from_slice(b"vide");
        let mut mp4_video = box_atom(b"ftyp", b"mp42\x00\x00\x00\x00");
        mp4_video.extend(box_atom(b"moov", &box_atom(b"hdlr", &hdlr_vide)));
        assert_eq!(sniff_mime(&mp4_video), Some("video/mp4"));

        // EBML WebM audio-only (even if Cluster payload contains 0x83 0x81 0x01) vs video
        let webm_audio = [
            0x1A, 0x45, 0xDF, 0xA3, 0x42, 0x82, 0x84, b'w', b'e', b'b', b'm', 0x16, 0x54, 0xAE,
            0x6B, 0x83, 0x83, 0x81, 0x02, 0x1F, 0x43, 0xB6, 0x75, 0x83, 0x83, 0x81, 0x01,
        ];
        assert_eq!(sniff_mime(&webm_audio), Some("audio/webm"));
        let webm_video = [
            0x1A, 0x45, 0xDF, 0xA3, 0x42, 0x82, 0x84, b'w', b'e', b'b', b'm', 0x16, 0x54, 0xAE,
            0x6B, 0x86, 0x83, 0x81, 0x01, 0x83, 0x81, 0x02,
        ];
        assert_eq!(sniff_mime(&webm_video), Some("video/webm"));
    }

    #[test]
    fn probe_media_mime_detects_video_track_after_large_audio_track() {
        let mut hdlr_soun = vec![0u8; 8];
        hdlr_soun.extend_from_slice(b"soun");
        let mut hdlr_vide = vec![0u8; 8];
        hdlr_vide.extend_from_slice(b"vide");
        let mut audio_mdia = box_atom(b"hdlr", &hdlr_soun);
        audio_mdia.extend(box_atom(b"minf", &vec![0u8; 80 * 1024]));
        let audio_trak = box_atom(b"trak", &box_atom(b"mdia", &audio_mdia));
        let video_trak = box_atom(b"trak", &box_atom(b"mdia", &box_atom(b"hdlr", &hdlr_vide)));
        let mut moov_body = audio_trak;
        moov_body.extend(video_trak);
        let mut file = box_atom(b"ftyp", b"mp42\x00\x00\x00\x00");
        file.extend(box_atom(b"moov", &moov_body));
        let probed = probe_media_mime(file.len() as u64, |off, len| {
            let start = off as usize;
            let end = (start + len).min(file.len());
            Ok(file[start..end].to_vec())
        })
        .unwrap();
        assert_eq!(probed, Some("video/mp4"));
    }

    #[test]
    fn migrated_video_artifact_accepts_legacy_immutable_attachment_ref_and_rejects_unmigrated_file()
    {
        use crate::artifact::{Artifact, ArtifactKind, ArtifactSource};
        let mut video_art = Artifact {
            id: "a1".into(),
            session_id: "s1".into(),
            turn_id: "t1".into(),
            created_at: 1,
            name: "clip.ts".into(),
            kind: ArtifactKind::Video,
            size_bytes: 128,
            mime_type: Some("video/mp2t".into()),
            source: ArtifactSource::UserUpload,
            summary: None,
        };
        let legacy_code_ref = AttachmentRef {
            kind: AttachmentKind::Code,
            name: "clip.ts".into(),
            mime_type: "video/mp2t".into(),
            bytes: 128,
            storage_ref: StorageRef::SessionFile {
                session_id: "s1".into(),
                relative_path: "a1".into(),
            },
        };
        assert!(video_art.validate_attachment(&legacy_code_ref).is_ok());

        video_art.kind = ArtifactKind::File;
        assert!(video_art.validate_attachment(&legacy_code_ref).is_err());
        // Mismatched new Audio/Video ref against legacy File artifact must still fail.
        let forged_video_ref = AttachmentRef {
            kind: AttachmentKind::Video,
            ..legacy_code_ref.clone()
        };
        assert!(video_art.validate_attachment(&forged_video_ref).is_err());
    }

    #[test]
    fn probe_media_mime_locates_non_faststart_moov_at_eof() {
        let mut hdlr_soun = vec![0u8; 8];
        hdlr_soun.extend_from_slice(b"soun");
        let ftyp = box_atom(b"ftyp", b"mp42\x00\x00\x00\x00");
        let mdat = box_atom(b"mdat", &vec![0xAA; 96 * 1024]);
        let moov = box_atom(b"moov", &box_atom(b"hdlr", &hdlr_soun));
        let mut file = Vec::new();
        file.extend_from_slice(&ftyp);
        file.extend_from_slice(&mdat);
        file.extend_from_slice(&moov);
        let probed = probe_media_mime(file.len() as u64, |off, len| {
            let start = off as usize;
            let end = (start + len).min(file.len());
            Ok(file[start..end].to_vec())
        })
        .unwrap();
        assert_eq!(probed, Some("audio/mp4"));
    }

    #[test]
    fn attachment_kind_uses_mime_for_audio_and_video_only() {
        assert_eq!(
            AttachmentKind::from_metadata("audio/wav", "clip.bin"),
            AttachmentKind::Audio
        );
        assert_eq!(
            AttachmentKind::from_metadata("video/mp4", "clip.bin"),
            AttachmentKind::Video
        );
        assert_eq!(
            AttachmentKind::from_metadata("application/octet-stream", "spoofed.mp3"),
            AttachmentKind::Other
        );
        assert_eq!(
            AttachmentKind::from_metadata("application/octet-stream", "spoofed.mp4"),
            AttachmentKind::Other
        );
    }

    #[test]
    fn input_modalities_resolution_and_matching() {
        use crate::configuration::{ModelModalities, ModelModality};
        let astra = InputModalities::resolve(
            Some(&ModelModalities {
                input: vec![
                    ModelModality::Text,
                    ModelModality::Image,
                    ModelModality::Audio,
                    ModelModality::Video,
                    ModelModality::Pdf,
                ],
                output: vec![ModelModality::Text],
            }),
            None,
        );
        assert!(astra.allows_mime("image/png"));
        assert!(astra.allows_mime("audio/wav"));
        assert!(astra.allows_mime("video/mp4"));
        assert!(astra.allows_mime("application/pdf"));

        let codex = InputModalities::resolve(
            Some(&ModelModalities {
                input: vec![
                    ModelModality::Text,
                    ModelModality::Image,
                    ModelModality::Audio,
                ],
                output: vec![ModelModality::Text],
            }),
            None,
        );
        assert!(codex.allows_mime("audio/mpeg"));
        assert!(!codex.allows_mime("video/mp4"));
    }
}
