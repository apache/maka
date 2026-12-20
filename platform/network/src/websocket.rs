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

mod deflate;

pub use deflate::{DeflateCompressor, DeflateConfig, MIN_COMPRESS_BYTES, OFFER_HEADER};

use crate::Error;
use bytes::{Buf, BufMut, Bytes, BytesMut};
use deflate::{DeflateDecompressor, parse_negotiated_extensions};
use futures_util::{Sink, SinkExt, Stream, StreamExt, ready};
use reqwest::{
    StatusCode, Version,
    header::{self, HeaderMap, HeaderValue},
};
use std::{
    collections::VecDeque,
    io::{self, Cursor},
    pin::Pin,
    task::{Context, Poll},
};
use tokio_tungstenite::tungstenite::{
    Message, Utf8Bytes,
    error::{CapacityError, Error as WsError, ProtocolError},
    handshake::{client::generate_key, derive_accept_key},
    protocol::frame::{
        CloseFrame, Frame, FrameHeader,
        coding::{CloseCode, Control, Data, OpCode},
    },
};
use tokio_util::codec::{Decoder, Encoder, Framed};

const DEFAULT_MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
const MAX_CONTROL_PAYLOAD_BYTES: usize = 125;
const MAX_FRAME_RESERVE_BYTES: usize = 64 * 1024;
const MAX_PENDING_CONTROL_FRAMES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WsState {
    Active,
    ClosedByPeer,
    ClosedByUs,
    CloseAcknowledged,
    Terminated,
}

impl WsState {
    fn can_read(self) -> bool {
        matches!(self, Self::Active | Self::ClosedByUs)
    }

    fn can_write(self) -> bool {
        matches!(self, Self::Active)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MessageKind {
    Text,
    Binary,
}

struct IncompleteMessage {
    kind: MessageKind,
    compressed: bool,
    compressed_bytes: usize,
    buf: Vec<u8>,
}

struct WsFrameCodec {
    max_frame_size: usize,
    pending_header: Option<(FrameHeader, usize)>,
}

impl WsFrameCodec {
    fn new(max_frame_size: usize) -> Self {
        Self {
            max_frame_size,
            pending_header: None,
        }
    }
}

impl Decoder for WsFrameCodec {
    type Item = Frame;
    type Error = WsError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        let (header, len) = match self.pending_header.take() {
            Some(pending) => pending,
            None => {
                let mut cursor = Cursor::new(src.as_ref());
                let Some((header, payload_len)) = FrameHeader::parse(&mut cursor)? else {
                    return Ok(None);
                };
                if header.mask.is_some() {
                    return Err(WsError::Protocol(ProtocolError::MaskedFrameFromServer));
                }
                if payload_len >= (1u64 << 63) {
                    return Err(WsError::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid 64-bit WebSocket payload length",
                    )));
                }
                if header.rsv2 || header.rsv3 {
                    return Err(WsError::Protocol(ProtocolError::NonZeroReservedBits));
                }
                if matches!(header.opcode, OpCode::Control(_)) {
                    if !header.is_final {
                        return Err(WsError::Protocol(ProtocolError::FragmentedControlFrame));
                    }
                    if payload_len > MAX_CONTROL_PAYLOAD_BYTES as u64 {
                        return Err(WsError::Protocol(ProtocolError::ControlFrameTooBig));
                    }
                    if header.rsv1 {
                        return Err(WsError::Protocol(ProtocolError::NonZeroReservedBits));
                    }
                }
                if payload_len > self.max_frame_size as u64 {
                    return Err(WsError::Capacity(CapacityError::MessageTooLong {
                        size: usize::try_from(payload_len).unwrap_or(usize::MAX),
                        max_size: self.max_frame_size,
                    }));
                }
                let header_len = cursor.position() as usize;
                src.advance(header_len);
                (header, payload_len as usize)
            }
        };

        if src.len() < len {
            src.reserve((len - src.len()).min(MAX_FRAME_RESERVE_BYTES));
            self.pending_header = Some((header, len));
            return Ok(None);
        }

        let payload = src.split_to(len).freeze();
        Ok(Some(Frame::from_payload(header, payload)))
    }

    fn decode_eof(&mut self, buf: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        if let Some(frame) = self.decode(buf)? {
            return Ok(Some(frame));
        }
        if self.pending_header.is_some() || !buf.is_empty() {
            return Err(WsError::Protocol(
                ProtocolError::ResetWithoutClosingHandshake,
            ));
        }
        Ok(None)
    }
}

impl Encoder<Frame> for WsFrameCodec {
    type Error = WsError;

    fn encode(&mut self, mut frame: Frame, dst: &mut BytesMut) -> Result<(), Self::Error> {
        let mut mask = [0u8; 4];
        getrandom::fill(&mut mask)
            .map_err(|err| WsError::Io(io::Error::other(format!("random mask failed: {err}"))))?;
        frame.header_mut().mask = Some(mask);
        let payload = frame.payload();
        dst.reserve(frame.len());
        frame
            .header()
            .format(payload.len() as u64, &mut dst.writer())?;
        let payload_start = dst.len();
        dst.extend_from_slice(payload);
        for (idx, byte) in dst[payload_start..].iter_mut().enumerate() {
            *byte ^= mask[idx & 3];
        }
        Ok(())
    }
}

pub struct Socket {
    framed: Framed<reqwest::Upgraded, WsFrameCodec>,
    state: WsState,
    incomplete: Option<IncompleteMessage>,
    deflate_config: Option<DeflateConfig>,
    outbound_deflate: Option<DeflateCompressor>,
    inbound_deflate: Option<DeflateDecompressor>,
    pending_control: VecDeque<Frame>,
    close_queued: bool,
    control_needs_flush: bool,
    max_message_size: usize,
    max_decompressed_size: usize,
}

impl Socket {
    fn new(upgraded: reqwest::Upgraded, limit: usize, deflate: Option<DeflateConfig>) -> Self {
        let effective_limit = if limit == usize::MAX {
            DEFAULT_MAX_DECOMPRESSED_BYTES
        } else {
            limit
        };
        let outbound_deflate = deflate.map(DeflateCompressor::new);
        let inbound_deflate = deflate.map(DeflateDecompressor::new);
        Self {
            framed: Framed::new(upgraded, WsFrameCodec::new(effective_limit)),
            state: WsState::Active,
            incomplete: None,
            deflate_config: deflate,
            outbound_deflate,
            inbound_deflate,
            pending_control: VecDeque::new(),
            close_queued: false,
            control_needs_flush: false,
            max_message_size: effective_limit,
            max_decompressed_size: effective_limit,
        }
    }

    pub fn deflate_config(&self) -> Option<DeflateConfig> {
        self.deflate_config
    }

    pub fn take_outbound_deflate(&mut self) -> Option<DeflateCompressor> {
        self.outbound_deflate.take()
    }

    fn terminate(&mut self) {
        self.state = WsState::Terminated;
        self.incomplete = None;
    }

    fn enqueue_pong(&mut self, data: Bytes) {
        if self.close_queued {
            return;
        }
        if self.pending_control.len() >= MAX_PENDING_CONTROL_FRAMES {
            self.pending_control.pop_front();
        }
        self.pending_control.push_back(Frame::pong(data));
    }

    fn enqueue_close(&mut self, close: Option<CloseFrame>) {
        if self.close_queued {
            return;
        }
        self.close_queued = true;
        if self.pending_control.len() >= MAX_PENDING_CONTROL_FRAMES {
            self.pending_control.pop_front();
        }
        self.pending_control.push_back(Frame::close(close));
    }

    fn flush_pending_control(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WsError>> {
        while !self.pending_control.is_empty() {
            ready!(self.framed.poll_ready_unpin(cx))?;
            if let Some(control) = self.pending_control.pop_front() {
                self.framed.start_send_unpin(control)?;
                self.control_needs_flush = true;
            }
        }
        Poll::Ready(Ok(()))
    }

    fn try_flush_pending_control(&mut self, cx: &mut Context<'_>) -> Result<(), WsError> {
        while !self.pending_control.is_empty() {
            match self.framed.poll_ready_unpin(cx) {
                Poll::Ready(Ok(())) => {
                    if let Some(control) = self.pending_control.pop_front() {
                        self.framed.start_send_unpin(control)?;
                        self.control_needs_flush = true;
                    }
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Pending => return Ok(()),
            }
        }
        if self.control_needs_flush {
            match self.framed.poll_flush_unpin(cx) {
                Poll::Ready(Ok(())) => self.control_needs_flush = false,
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Pending => {}
            }
        }
        Ok(())
    }

    fn handle_frame(&mut self, frame: Frame) -> Result<Option<Message>, WsError> {
        if !self.state.can_read() {
            return Err(WsError::Protocol(ProtocolError::ReceivedAfterClosing));
        }

        let hdr = frame.header();
        if hdr.rsv2 || hdr.rsv3 {
            return Err(WsError::Protocol(ProtocolError::NonZeroReservedBits));
        }
        if hdr.rsv1 {
            let allowed = self.inbound_deflate.is_some()
                && matches!(hdr.opcode, OpCode::Data(Data::Text | Data::Binary));
            if !allowed {
                return Err(WsError::Protocol(ProtocolError::NonZeroReservedBits));
            }
        }

        match hdr.opcode {
            OpCode::Control(ctl) => {
                if !hdr.is_final {
                    return Err(WsError::Protocol(ProtocolError::FragmentedControlFrame));
                }
                if frame.payload().len() > MAX_CONTROL_PAYLOAD_BYTES {
                    return Err(WsError::Protocol(ProtocolError::ControlFrameTooBig));
                }
                match ctl {
                    Control::Close => {
                        let close = parse_close_payload(frame.into_payload())?;
                        Ok(self.handle_close(close).map(Message::Close))
                    }
                    Control::Ping => {
                        let data = frame.into_payload();
                        if self.state == WsState::Active {
                            self.enqueue_pong(data.clone());
                        }
                        Ok(Some(Message::Ping(data)))
                    }
                    Control::Pong => Ok(Some(Message::Pong(frame.into_payload()))),
                    Control::Reserved(i) => {
                        Err(WsError::Protocol(ProtocolError::UnknownControlFrameType(i)))
                    }
                }
            }
            OpCode::Data(data) => {
                let fin = hdr.is_final;
                let compressed = hdr.rsv1;
                let payload = frame.into_payload();
                match data {
                    Data::Continue => {
                        let Some(incomplete) = self.incomplete.as_mut() else {
                            return Err(WsError::Protocol(ProtocolError::UnexpectedContinueFrame));
                        };
                        if incomplete.compressed {
                            let new_compressed =
                                incomplete.compressed_bytes.saturating_add(payload.len());
                            check_size(new_compressed, self.max_message_size)?;
                            incomplete.compressed_bytes = new_compressed;
                            let decompressor = self
                                .inbound_deflate
                                .as_mut()
                                .ok_or(WsError::Protocol(ProtocolError::NonZeroReservedBits))?;
                            decompressor.push(
                                &payload,
                                &mut incomplete.buf,
                                self.max_decompressed_size,
                            )?;
                        } else {
                            let new_len = incomplete.buf.len().saturating_add(payload.len());
                            check_size(new_len, self.max_message_size)?;
                            incomplete.buf.extend_from_slice(&payload);
                        }
                        if !fin {
                            return Ok(None);
                        }
                        let mut complete = self.incomplete.take().expect("checked above");
                        if complete.compressed {
                            let decompressor = self
                                .inbound_deflate
                                .as_mut()
                                .ok_or(WsError::Protocol(ProtocolError::NonZeroReservedBits))?;
                            decompressor.finish(&mut complete.buf, self.max_decompressed_size)?;
                        }
                        finish_data_message(complete.kind, Bytes::from(complete.buf)).map(Some)
                    }
                    Data::Text | Data::Binary => {
                        if self.incomplete.is_some() {
                            return Err(WsError::Protocol(ProtocolError::ExpectedFragment(data)));
                        }
                        let kind = if data == Data::Text {
                            MessageKind::Text
                        } else {
                            MessageKind::Binary
                        };
                        check_size(payload.len(), self.max_message_size)?;
                        if fin {
                            if compressed {
                                let decompressor = self
                                    .inbound_deflate
                                    .as_mut()
                                    .ok_or(WsError::Protocol(ProtocolError::NonZeroReservedBits))?;
                                let mut out = Vec::new();
                                decompressor.push(
                                    &payload,
                                    &mut out,
                                    self.max_decompressed_size,
                                )?;
                                decompressor.finish(&mut out, self.max_decompressed_size)?;
                                finish_data_message(kind, Bytes::from(out)).map(Some)
                            } else {
                                finish_data_message(kind, payload).map(Some)
                            }
                        } else {
                            let mut buf = Vec::new();
                            if compressed {
                                let decompressor = self
                                    .inbound_deflate
                                    .as_mut()
                                    .ok_or(WsError::Protocol(ProtocolError::NonZeroReservedBits))?;
                                decompressor.push(
                                    &payload,
                                    &mut buf,
                                    self.max_decompressed_size,
                                )?;
                            } else {
                                buf.extend_from_slice(&payload);
                            }
                            self.incomplete = Some(IncompleteMessage {
                                kind,
                                compressed,
                                compressed_bytes: if compressed { payload.len() } else { 0 },
                                buf,
                            });
                            Ok(None)
                        }
                    }
                    Data::Reserved(i) => {
                        Err(WsError::Protocol(ProtocolError::UnknownDataFrameType(i)))
                    }
                }
            }
        }
    }

    fn handle_close(&mut self, close: Option<CloseFrame>) -> Option<Option<CloseFrame>> {
        match self.state {
            WsState::Active => {
                self.state = WsState::ClosedByPeer;
                let normalized = close.map(|frame| {
                    if frame.code.is_allowed() {
                        frame
                    } else {
                        CloseFrame {
                            code: CloseCode::Protocol,
                            reason: Utf8Bytes::from_static("Protocol violation"),
                        }
                    }
                });
                self.enqueue_close(normalized.clone());
                Some(normalized)
            }
            WsState::ClosedByUs => {
                self.state = WsState::CloseAcknowledged;
                Some(close)
            }
            WsState::ClosedByPeer | WsState::CloseAcknowledged | WsState::Terminated => None,
        }
    }

    fn encode_data_message(&mut self, opcode: Data, payload: Bytes) -> Result<Frame, WsError> {
        if payload.len() >= MIN_COMPRESS_BYTES
            && let Some(compressor) = self.outbound_deflate.as_mut()
            && compressor.can_compress()
        {
            let compressed = compressor.compress_message(&payload)?;
            let mut frame = Frame::message(compressed, OpCode::Data(opcode), true);
            frame.header_mut().rsv1 = true;
            return Ok(frame);
        }
        Ok(Frame::message(payload, OpCode::Data(opcode), true))
    }
}

impl Stream for Socket {
    type Item = Result<Message, WsError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.state == WsState::Terminated {
            return Poll::Ready(None);
        }
        if let Err(err) = this.try_flush_pending_control(cx) {
            this.terminate();
            return Poll::Ready(Some(Err(err)));
        }
        loop {
            match ready!(this.framed.poll_next_unpin(cx)) {
                Some(Ok(frame)) => match this.handle_frame(frame) {
                    Ok(Some(message)) => {
                        if let Err(err) = this.try_flush_pending_control(cx) {
                            this.terminate();
                            return Poll::Ready(Some(Err(err)));
                        }
                        return Poll::Ready(Some(Ok(message)));
                    }
                    Ok(None) => continue,
                    Err(err) => {
                        this.terminate();
                        return Poll::Ready(Some(Err(err)));
                    }
                },
                Some(Err(err)) => {
                    this.terminate();
                    return Poll::Ready(Some(Err(err)));
                }
                None => {
                    let prev = this.state;
                    this.terminate();
                    if matches!(prev, WsState::ClosedByPeer | WsState::CloseAcknowledged) {
                        return Poll::Ready(None);
                    }
                    return Poll::Ready(Some(Err(WsError::Protocol(
                        ProtocolError::ResetWithoutClosingHandshake,
                    ))));
                }
            }
        }
    }
}

impl Sink<Message> for Socket {
    type Error = WsError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        ready!(this.flush_pending_control(cx))?;
        this.framed.poll_ready_unpin(cx)
    }

    fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        let this = self.get_mut();
        if !this.state.can_write() {
            return Err(WsError::Protocol(ProtocolError::SendAfterClosing));
        }
        let frame = match item {
            Message::Text(text) => this.encode_data_message(Data::Text, Bytes::from(text))?,
            Message::Binary(bytes) => this.encode_data_message(Data::Binary, bytes)?,
            Message::Ping(data) => Frame::ping(data),
            Message::Pong(data) => Frame::pong(data),
            Message::Close(close) => {
                this.state = WsState::ClosedByUs;
                this.close_queued = true;
                Frame::close(close)
            }
            Message::Frame(frame) => frame,
        };
        this.framed.start_send_unpin(frame)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        ready!(this.flush_pending_control(cx))?;
        ready!(this.framed.poll_flush_unpin(cx))?;
        this.control_needs_flush = false;
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        ready!(this.flush_pending_control(cx))?;
        if this.state == WsState::Active {
            ready!(this.framed.poll_ready_unpin(cx))?;
            this.state = WsState::ClosedByUs;
            this.close_queued = true;
            this.framed.start_send_unpin(Frame::close(None))?;
        }
        ready!(this.framed.poll_close_unpin(cx))?;
        this.control_needs_flush = false;
        Poll::Ready(Ok(()))
    }
}

fn check_size(size: usize, max_size: usize) -> Result<(), WsError> {
    if size > max_size {
        return Err(WsError::Capacity(CapacityError::MessageTooLong {
            size,
            max_size,
        }));
    }
    Ok(())
}

fn finish_data_message(kind: MessageKind, payload: Bytes) -> Result<Message, WsError> {
    match kind {
        MessageKind::Text => Ok(Message::Text(payload.try_into()?)),
        MessageKind::Binary => Ok(Message::Binary(payload)),
    }
}

fn parse_close_payload(payload: Bytes) -> Result<Option<CloseFrame>, WsError> {
    match payload.len() {
        0 => Ok(None),
        1 => Err(WsError::Protocol(ProtocolError::InvalidCloseSequence)),
        _ => {
            let code = CloseCode::from(u16::from_be_bytes([payload[0], payload[1]]));
            let reason = Utf8Bytes::try_from(payload.slice(2..))?;
            Ok(Some(CloseFrame { code, reason }))
        }
    }
}

/// HTTP upgrade uses the same proxy/auth/TLS routing as ordinary requests.
/// Cancellation drops the handshake future; no response.create is sent here.
pub async fn connect_websocket(
    policy: &crate::Policy,
    client: reqwest::ClientBuilder,
    url: &str,
    mut headers: HeaderMap,
    limit: usize,
) -> Result<Socket, Error> {
    let key = generate_key();
    headers.remove(header::CONTENT_LENGTH);
    headers.remove(header::HOST);
    headers.remove(header::SEC_WEBSOCKET_EXTENSIONS);
    headers.remove(header::SEC_WEBSOCKET_PROTOCOL);
    headers
        .try_insert(header::CONNECTION, HeaderValue::from_static("Upgrade"))
        .map_err(|_| Error::InvalidHeaders)?;
    headers
        .try_insert(header::UPGRADE, HeaderValue::from_static("websocket"))
        .map_err(|_| Error::InvalidHeaders)?;
    headers
        .try_insert(
            header::SEC_WEBSOCKET_VERSION,
            HeaderValue::from_static("13"),
        )
        .map_err(|_| Error::InvalidHeaders)?;
    headers
        .try_insert(
            header::SEC_WEBSOCKET_KEY,
            HeaderValue::from_str(&key).map_err(|_| Error::InvalidHeaders)?,
        )
        .map_err(|_| Error::InvalidHeaders)?;
    headers
        .try_insert(
            header::SEC_WEBSOCKET_EXTENSIONS,
            HeaderValue::from_static(OFFER_HEADER),
        )
        .map_err(|_| Error::InvalidHeaders)?;
    let target = reqwest::Url::parse(url).map_err(|_| Error::InvalidHeaders)?;
    policy.check_request_headers(&target, &headers, false, false)?;
    let response = client
        .redirect(reqwest::redirect::Policy::none())
        .http1_only()
        .build()?
        .get(url)
        .version(Version::HTTP_11)
        .headers(headers)
        .send()
        .await?;
    let response_headers = response.headers();
    let accept = derive_accept_key(key.as_bytes());
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(Error::UpgradeRejected(response.status().as_u16()));
    }
    if response_headers
        .get_all(header::SEC_WEBSOCKET_ACCEPT)
        .iter()
        .count()
        != 1
        || response_headers
            .get(header::SEC_WEBSOCKET_ACCEPT)
            .is_none_or(|value| value.as_bytes() != accept.as_bytes())
        || !has_token(response_headers, header::CONNECTION, "upgrade")
        || !has_token(response_headers, header::UPGRADE, "websocket")
        || response_headers.contains_key(header::SEC_WEBSOCKET_PROTOCOL)
    {
        return Err(Error::InvalidUpgrade);
    }
    let deflate = parse_negotiated_extensions(response_headers)?;
    Ok(Socket::new(response.upgrade().await?, limit, deflate))
}

fn has_token(headers: &HeaderMap, name: header::HeaderName, expected: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(expected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_rejects_oversized_control_frame_and_msb_length_before_reserve() {
        let mut codec = WsFrameCodec::new(DEFAULT_MAX_DECOMPRESSED_BYTES);

        // 10-byte Ping frame header claiming a 64 MiB payload must fail immediately
        // without reserving 64 MiB.
        let mut ping_64m = BytesMut::with_capacity(64);
        ping_64m.extend_from_slice(&[0x89, 127]);
        ping_64m.extend_from_slice(&(64u64 * 1024 * 1024).to_be_bytes());
        let err = codec.decode(&mut ping_64m).unwrap_err();
        assert!(matches!(
            err,
            WsError::Protocol(ProtocolError::ControlFrameTooBig)
        ));
        assert!(
            ping_64m.capacity() < 1024,
            "must not reserve for rejected control frame, cap={}",
            ping_64m.capacity()
        );

        // 64-bit length with MSB=1 must be rejected immediately.
        let mut msb_set = BytesMut::with_capacity(64);
        msb_set.extend_from_slice(&[0x82, 127]);
        msb_set.extend_from_slice(&(1u64 << 63).to_be_bytes());
        let err = codec.decode(&mut msb_set).unwrap_err();
        assert!(matches!(
            err,
            WsError::Io(ref io) if io.kind() == io::ErrorKind::InvalidData
        ));

        // Fragmented control frame header must be rejected before buffering payload.
        let mut frag_ping = BytesMut::from(&[0x09u8, 0x05][..]);
        let err = codec.decode(&mut frag_ping).unwrap_err();
        assert!(matches!(
            err,
            WsError::Protocol(ProtocolError::FragmentedControlFrame)
        ));

        // Non-zero RSV2 must be rejected before buffering payload.
        let mut rsv2 = BytesMut::from(&[0xA1u8, 0x10][..]);
        let err = codec.decode(&mut rsv2).unwrap_err();
        assert!(matches!(
            err,
            WsError::Protocol(ProtocolError::NonZeroReservedBits)
        ));

        // Legitimate 10 MiB data frame header with no payload yet must cap reserve.
        let mut large_hdr = BytesMut::with_capacity(64);
        large_hdr.extend_from_slice(&[0x82, 127]);
        large_hdr.extend_from_slice(&(10u64 * 1024 * 1024).to_be_bytes());
        assert!(codec.decode(&mut large_hdr).unwrap().is_none());
        assert!(
            large_hdr.capacity() <= MAX_FRAME_RESERVE_BYTES + 128,
            "reserve must be bounded, cap={}",
            large_hdr.capacity()
        );
    }
}
