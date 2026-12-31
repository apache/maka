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

//! Main-thread integration test and latency probe for macOS `AVSpeechSynthesizer` PCM TTS.
//!
//! Uses `harness = false` because Apple's `AVSpeechSynthesizer` delivers speech daemon
//! callbacks via `CFRunLoopGetMain` / `dispatch_get_main_queue`, which libtest blocks in
//! standard worker-thread tests.

#[cfg(target_os = "macos")]
fn main() {
    use maka_workbench::bindings::cascade::{
        CASCADE_OUTPUT_HZ, CascadeTts, SynthesizedClauseMeta, SystemCascadeTts,
        compute_aligned_prefix, list_system_tts_voices, pump_macos_main_runloop_once,
        resolve_effective_tts_voice, synthesize_macos_avspeech_blocking,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Instant;
    use tokio_util::sync::CancellationToken;

    struct FinishGuard(Arc<AtomicBool>);
    impl Drop for FinishGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    let samples = [
        "你好，欢迎使用本地语音管线。",
        "Hello from Maka local voice cascade.",
        "我们现在开始测试中文和英文混排，比如 Qwen3 ASR 和 PlaybackQueue。",
        "已经帮你检查完构建脚本，现在可以运行全量门禁。",
        "PlaybackQueue clears buffered audio in microseconds when interrupted.",
    ];

    // 0. Enumerate installed macOS AVSpeechSynthesisVoice catalog.
    let voices = list_system_tts_voices();
    assert!(
        !voices.is_empty(),
        "expected macOS AVSpeechSynthesisVoice::speechVoices to return installed voices"
    );
    for pair in voices.windows(2) {
        let a = (
            pair[0].language.to_ascii_lowercase(),
            pair[0].name.to_ascii_lowercase(),
            pair[0].id.as_str(),
        );
        let b = (
            pair[1].language.to_ascii_lowercase(),
            pair[1].name.to_ascii_lowercase(),
            pair[1].id.as_str(),
        );
        assert!(a <= b, "voices should be sorted by language/name: {pair:?}");
    }
    let selected_en_voice = voices
        .iter()
        .find(|voice| voice.language.to_ascii_lowercase().starts_with("en"))
        .or_else(|| voices.first())
        .map(|voice| voice.id.clone());

    // 1. Direct main-thread synthesis (also warms up the shared AVSpeechSynthesizer).
    let cold_start = Instant::now();
    let warm = synthesize_macos_avspeech_blocking(samples[0], None, CASCADE_OUTPUT_HZ)
        .expect("main-thread AVSpeechSynthesizer should produce PCM16");
    let cold_ms = cold_start.elapsed().as_millis() as u64;
    assert_eq!(warm.sample_rate, CASCADE_OUTPUT_HZ);
    assert!(!warm.pcm.is_empty(), "expected non-empty PCM output");
    let warm_peak = warm.pcm.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
    assert!(warm_peak > 0, "expected audible non-zero PCM waveform");
    if let Some(voice_id) = selected_en_voice.as_deref() {
        let with_voice = synthesize_macos_avspeech_blocking(
            "Hello from selected voice.",
            Some(voice_id),
            CASCADE_OUTPUT_HZ,
        )
        .expect("synthesis with an enumerated AVSpeechSynthesisVoice should succeed");
        assert!(
            !with_voice.pcm.is_empty(),
            "expected non-empty PCM for explicit voice"
        );
    }
    let fallback_voice = synthesize_macos_avspeech_blocking(
        "Fallback voice check.",
        Some("com.maka.nonexistent.voice.id"),
        CASCADE_OUTPUT_HZ,
    )
    .expect("unavailable voice ID should gracefully fall back to system default");
    assert!(
        !fallback_voice.pcm.is_empty(),
        "expected non-empty PCM when falling back to system default voice"
    );
    for requested in [None, Some("com.maka.nonexistent.voice.id")] {
        let resolved =
            resolve_effective_tts_voice(requested, "明日は晴れです。", Some("zh-CN"), &voices);
        assert_eq!(
            resolved.as_deref(),
            Some("ja-JP"),
            "Japanese text must not be routed to zh-CN / Tingting when voice is {requested:?}"
        );
    }

    let warm_audio_ms = (warm.pcm.len() as u64) * 1000 / u64::from(warm.sample_rate);
    eprintln!(
        "[macos_tts_probe:cold_main] text_len={} synth_ms={} audio_ms={} boundaries={}",
        samples[0].chars().count(),
        cold_ms,
        warm_audio_ms,
        warm.word_boundaries.len()
    );

    // 2. Production background-thread synthesis path while main thread pumps CFRunLoop
    // (mirrors the live Maka desktop-shell AppKit main RunLoop).
    let finished = Arc::new(AtomicBool::new(false));
    let finished_bg = Arc::clone(&finished);
    let handle = std::thread::spawn(move || {
        let _finish_guard = FinishGuard(finished_bg);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(async move {
            let tts = SystemCascadeTts::default();
            let mut latencies_ms = Vec::new();
            for text in samples {
                let start = Instant::now();
                let synth = tts
                    .synthesize(text.to_owned(), CancellationToken::new())
                    .await
                    .expect("background SystemCascadeTts should synthesize PCM on macOS");
                let elapsed_ms = start.elapsed().as_millis() as u64;
                latencies_ms.push(elapsed_ms);
                assert_eq!(synth.sample_rate, CASCADE_OUTPUT_HZ);
                assert!(!synth.pcm.is_empty(), "expected non-empty PCM for {text:?}");
                let peak = synth
                    .pcm
                    .iter()
                    .map(|s| s.unsigned_abs())
                    .max()
                    .unwrap_or(0);
                assert!(peak > 0, "expected non-zero PCM waveform for {text:?}");
                let duration_ms = (synth.pcm.len() as u64) * 1000 / u64::from(synth.sample_rate);
                eprintln!(
                    "[macos_tts_probe:warm_bg] text_len={} synth_ms={} audio_ms={} boundaries={}",
                    text.chars().count(),
                    elapsed_ms,
                    duration_ms,
                    synth.word_boundaries.len()
                );
                if !synth.word_boundaries.is_empty() {
                    let meta = SynthesizedClauseMeta {
                        text: text.to_owned(),
                        total_audio_ms: duration_ms,
                        word_boundaries: synth.word_boundaries,
                    };
                    // Completed-word alignment must never commit an unspoken word after 1 ms.
                    assert_eq!(
                        compute_aligned_prefix(&meta, 1),
                        "",
                        "1 ms of playback must not commit an unspoken first word for {text:?}"
                    );
                    let mid = compute_aligned_prefix(&meta, duration_ms / 2);
                    assert!(
                        !mid.is_empty() && mid.len() <= text.len(),
                        "expected valid word-boundary aligned prefix for {text:?}, got {mid:?}"
                    );
                }
            }
            latencies_ms
        })
    });

    while !finished.load(Ordering::Acquire) {
        pump_macos_main_runloop_once(0.01);
    }
    let latencies_ms = handle.join().expect("background TTS worker thread");
    let mut sorted = latencies_ms.clone();
    sorted.sort_unstable();
    let p50 = sorted[sorted.len() / 2];
    let p95 = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)];
    eprintln!(
        "[macos_tts_probe:summary] count={} all_ms={:?} p50_ms={} p95_ms={}",
        latencies_ms.len(),
        latencies_ms,
        p50,
        p95
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {
    use maka_workbench::bindings::cascade::{CascadeTts, SystemCascadeTts};
    use tokio_util::sync::CancellationToken;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let err = rt
        .block_on(SystemCascadeTts::default().synthesize("hello".into(), CancellationToken::new()))
        .expect_err("non-macOS platforms should cleanly gate AVSpeechSynthesizer");
    assert!(err.contains("macOS"));
}
