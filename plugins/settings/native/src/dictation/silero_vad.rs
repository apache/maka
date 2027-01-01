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

//! MIT-licensed Silero VAD v5 `VadDetector` implementation with dynamic ONNX Runtime
//! loading (`ort/load-dynamic`) and automatic graceful fallback to `EnergyVadDetector`.
//!
//! Tensor contract for Silero VAD v5 @ 16 kHz:
//! - Input `input`: `f32[1, 576]` = 64-sample rolling context + 512 new audio samples (32 ms)
//! - Input `state`: `f32[2, 1, 128]` = 256-float recurrent hidden state carried across frames
//! - Input `sr`: `i64[1]` = `[16000]`
//! - Output `output`: `f32[1, 1]` = frame speech probability in `[0.0, 1.0]`
//! - Output `stateN`: `f32[2, 1, 128]` = updated recurrent hidden state

use super::assets::{
    AssetInstallStatus, ONNX_RUNTIME_ASSET_ID, SILERO_VAD_V5_ASSET_ID, VoiceAssetManager,
};
use super::streaming::{VOICE_SAMPLE_RATE_HZ, VoiceError};
use super::vad::{EnergyVadDetector, VadConfig, VadDecision, VadDetector, pcm16_rms_normalized};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const SILERO_V5_SAMPLE_RATE_HZ: i64 = VOICE_SAMPLE_RATE_HZ as i64;
pub const SILERO_V5_FRAME_SAMPLES: usize = 512;
pub const SILERO_V5_CONTEXT_SAMPLES: usize = 64;
pub const SILERO_V5_INPUT_LEN: usize = SILERO_V5_CONTEXT_SAMPLES + SILERO_V5_FRAME_SAMPLES;
pub const SILERO_V5_STATE_LEN: usize = 2 * 128;
pub const DEFAULT_SILERO_SPEECH_THRESHOLD: f32 = 0.5;

static ORT_ENV_STATE: Mutex<Option<LoadedOrtEnv>> = Mutex::new(None);

struct LoadedOrtEnv {
    dylib_path: PathBuf,
    environment: Environment,
}

/// Active VAD implementation reported transparently to callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VadBackendKind {
    /// Neural Silero VAD v5 running through dynamically loaded ONNX Runtime.
    SileroV5,
    /// Zero-dependency RMS energy VAD (explicitly selected or degraded fallback).
    EnergyFallback,
    /// Caller-injected custom `VadDetector`.
    Custom,
}

/// Diagnostic metadata describing which VAD backend is active for a session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveVadInfo {
    pub backend: VadBackendKind,
    pub frame_samples: usize,
    pub speech_threshold: f32,
    /// Populated when Silero VAD was preferred but unavailable and degraded to energy VAD.
    pub fallback_reason: Option<String>,
}

/// Policy controlling whether a session prefers Silero VAD or forces a specific backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VadSelectionPolicy {
    /// Use Silero VAD v5 when both weights and ONNX Runtime are installed; otherwise
    /// automatically degrade to `EnergyVadDetector`.
    #[default]
    AutoPreferSilero,
    /// Always use `EnergyVadDetector` without touching ONNX Runtime or model files.
    ForceEnergy,
    /// Require Silero VAD v5 and fail closed if weights or ONNX Runtime are unavailable.
    RequireSilero,
}

/// Resolved filesystem paths needed to initialize `OrtSileroBackend`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SileroAssetPaths {
    pub model_path: PathBuf,
    pub ort_dylib_path: PathBuf,
}

/// Output of `resolve_vad_detector()` pairing the concrete detector with diagnostic metadata.
pub struct ResolvedVad {
    pub detector: Box<dyn VadDetector>,
    pub info: ActiveVadInfo,
}

/// Low-level inference kernel abstraction for Silero VAD v5.
///
/// Decoupling the ONNX step allows deterministic unit testing of the 64-sample
/// rolling context window, LSTM hidden-state carry/reset, threshold handling,
/// and error fail-closed behavior without bundling ONNX Runtime binaries.
pub trait SileroInferenceBackend: Send {
    fn infer_step(
        &mut self,
        input: &[f32; SILERO_V5_INPUT_LEN],
        state: &mut [f32; SILERO_V5_STATE_LEN],
        sample_rate: i64,
    ) -> Result<f32, VoiceError>;

    fn reset(&mut self) {}
}

/// Production `SileroInferenceBackend` backed by `ort` (`load-dynamic` + `api-17`).
pub struct OrtSileroBackend {
    session: Session,
}

impl OrtSileroBackend {
    /// Dynamically load ONNX Runtime from `ort_dylib_path` (once per process) and
    /// create a single-threaded CPU session for `model_path`.
    pub fn load(model_path: &Path, ort_dylib_path: &Path) -> Result<Self, VoiceError> {
        if !model_path.is_file() {
            return Err(VoiceError::Backend(format!(
                "Silero VAD model file not found at {}",
                model_path.display()
            )));
        }
        if !ort_dylib_path.is_file() {
            return Err(VoiceError::Backend(format!(
                "ONNX Runtime shared library not found at {}",
                ort_dylib_path.display()
            )));
        }

        let env = ensure_ort_environment(ort_dylib_path)?;
        let mut builder = Session::builder(&env).map_err(|err| {
            VoiceError::Backend(format!("Failed creating ONNX session builder: {err}"))
        })?;
        builder = builder.with_intra_threads(1).map_err(|err| {
            VoiceError::Backend(format!("Failed configuring ONNX intra threads: {err}"))
        })?;
        let session = builder.commit_from_file(model_path).map_err(|err| {
            VoiceError::Backend(format!("Failed loading Silero VAD ONNX model: {err}"))
        })?;

        Ok(Self { session })
    }
}

impl SileroInferenceBackend for OrtSileroBackend {
    fn infer_step(
        &mut self,
        input: &[f32; SILERO_V5_INPUT_LEN],
        state: &mut [f32; SILERO_V5_STATE_LEN],
        sample_rate: i64,
    ) -> Result<f32, VoiceError> {
        let sr_buf = [sample_rate];
        let input_tensor = TensorRef::from_array_view(([1usize, SILERO_V5_INPUT_LEN], &input[..]))
            .map_err(|err| {
                VoiceError::Backend(format!("Failed building Silero input tensor: {err}"))
            })?;
        let state_tensor = TensorRef::from_array_view(([2usize, 1usize, 128usize], &state[..]))
            .map_err(|err| {
                VoiceError::Backend(format!("Failed building Silero state tensor: {err}"))
            })?;
        let sr_tensor = TensorRef::from_array_view(([1usize], &sr_buf[..])).map_err(|err| {
            VoiceError::Backend(format!("Failed building Silero sr tensor: {err}"))
        })?;

        let outputs = self
            .session
            .run(ort::inputs![
                "input" => input_tensor,
                "state" => state_tensor,
                "sr" => sr_tensor,
            ])
            .map_err(|err| {
                VoiceError::Backend(format!("Silero VAD ONNX inference failed: {err}"))
            })?;

        let prob_value = outputs.get("output").ok_or_else(|| {
            VoiceError::Backend("Silero VAD ONNX output tensor 'output' is missing".into())
        })?;
        let (_, prob_slice) = prob_value.try_extract_tensor::<f32>().map_err(|err| {
            VoiceError::Backend(format!(
                "Failed extracting Silero probability tensor: {err}"
            ))
        })?;
        let prob = *prob_slice.first().ok_or_else(|| {
            VoiceError::Backend("Silero VAD ONNX output tensor 'output' is empty".into())
        })?;

        let next_state_value = outputs.get("stateN").ok_or_else(|| {
            VoiceError::Backend("Silero VAD ONNX output tensor 'stateN' is missing".into())
        })?;
        let (_, next_state_slice) =
            next_state_value
                .try_extract_tensor::<f32>()
                .map_err(|err| {
                    VoiceError::Backend(format!("Failed extracting Silero stateN tensor: {err}"))
                })?;
        if next_state_slice.len() != SILERO_V5_STATE_LEN {
            return Err(VoiceError::Backend(format!(
                "Silero VAD ONNX stateN length mismatch: expected {SILERO_V5_STATE_LEN}, got {}",
                next_state_slice.len()
            )));
        }
        state.copy_from_slice(next_state_slice);

        Ok(prob)
    }
}

pub(crate) fn ensure_ort_environment(dylib_path: &Path) -> Result<Environment, VoiceError> {
    let mut guard = ORT_ENV_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(loaded) = guard.as_ref() {
        if loaded.dylib_path != dylib_path {
            tracing::warn!(
                loaded = %loaded.dylib_path.display(),
                requested = %dylib_path.display(),
                "Reusing already initialized process-global ONNX Runtime environment from a different dylib path"
            );
        }
        return Ok(loaded.environment.clone());
    }

    let builder = ort::init_from(dylib_path).map_err(|err| {
        VoiceError::Backend(format!(
            "Failed dynamically loading ONNX Runtime from {}: {err}",
            dylib_path.display()
        ))
    })?;
    let environment = builder.with_telemetry(false).build().map_err(|err| {
        VoiceError::Backend(format!(
            "Failed initializing ONNX Runtime environment: {err}"
        ))
    })?;

    *guard = Some(LoadedOrtEnv {
        dylib_path: dylib_path.to_path_buf(),
        environment: environment.clone(),
    });

    // Release OrtEnv during process teardown in LIFO order BEFORE dyld runs
    // libonnxruntime's C++ static destructors (avoids macOS mutex-destroy abort).
    #[cfg(unix)]
    {
        extern "C" fn release_ort_env_at_exit() {
            if let Ok(mut slot) = ORT_ENV_STATE.lock() {
                let _ = slot.take();
            }
        }
        unsafe {
            libc::atexit(release_ort_env_at_exit);
        }
    }

    Ok(environment)
}

/// Stateful Silero VAD v5 `VadDetector` operating on 512-sample (32 ms @ 16 kHz) frames.
pub struct SileroVadDetector<B: SileroInferenceBackend = OrtSileroBackend> {
    backend: B,
    threshold: f32,
    context: [f32; SILERO_V5_CONTEXT_SAMPLES],
    state: [f32; SILERO_V5_STATE_LEN],
    input_buf: [f32; SILERO_V5_INPUT_LEN],
    consecutive_errors: u64,
}

impl SileroVadDetector<OrtSileroBackend> {
    /// Load a production Silero VAD v5 detector from local model & ONNX Runtime paths.
    pub fn from_paths(paths: &SileroAssetPaths, threshold: f32) -> Result<Self, VoiceError> {
        validate_silero_threshold(threshold)?;
        let backend = OrtSileroBackend::load(&paths.model_path, &paths.ort_dylib_path)?;
        Self::with_backend(backend, threshold)
    }
}

impl<B: SileroInferenceBackend> SileroVadDetector<B> {
    /// Construct a `SileroVadDetector` around any `SileroInferenceBackend`.
    pub fn with_backend(backend: B, threshold: f32) -> Result<Self, VoiceError> {
        validate_silero_threshold(threshold)?;
        Ok(Self {
            backend,
            threshold,
            context: [0.0; SILERO_V5_CONTEXT_SAMPLES],
            state: [0.0; SILERO_V5_STATE_LEN],
            input_buf: [0.0; SILERO_V5_INPUT_LEN],
            consecutive_errors: 0,
        })
    }

    pub fn threshold(&self) -> f32 {
        self.threshold
    }

    pub fn consecutive_errors(&self) -> u64 {
        self.consecutive_errors
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }
}

impl<B: SileroInferenceBackend> VadDetector for SileroVadDetector<B> {
    fn frame_samples(&self) -> usize {
        SILERO_V5_FRAME_SAMPLES
    }

    fn detect(&mut self, samples: &[i16]) -> VadDecision {
        let rms_energy = pcm16_rms_normalized(samples);

        // Prepend 64-sample rolling context from the previous frame.
        self.input_buf[..SILERO_V5_CONTEXT_SAMPLES].copy_from_slice(&self.context);

        // Convert up to 512 PCM16 samples to normalized f32; zero-pad short frames defensively.
        let copy_len = samples.len().min(SILERO_V5_FRAME_SAMPLES);
        for (dst, &sample) in self.input_buf
            [SILERO_V5_CONTEXT_SAMPLES..SILERO_V5_CONTEXT_SAMPLES + copy_len]
            .iter_mut()
            .zip(&samples[..copy_len])
        {
            *dst = f32::from(sample) / 32768.0;
        }
        if copy_len < SILERO_V5_FRAME_SAMPLES {
            self.input_buf[SILERO_V5_CONTEXT_SAMPLES + copy_len..SILERO_V5_INPUT_LEN].fill(0.0);
        }

        match self
            .backend
            .infer_step(&self.input_buf, &mut self.state, SILERO_V5_SAMPLE_RATE_HZ)
        {
            Ok(raw_prob) => {
                // Only advance rolling context after a successful inference step so
                // context and recurrent hidden state stay synchronized on transient errors.
                self.context.copy_from_slice(
                    &self.input_buf
                        [SILERO_V5_INPUT_LEN - SILERO_V5_CONTEXT_SAMPLES..SILERO_V5_INPUT_LEN],
                );
                self.consecutive_errors = 0;
                let confidence = if raw_prob.is_finite() {
                    raw_prob.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                VadDecision {
                    is_speech: confidence >= self.threshold && confidence > 0.0,
                    confidence,
                    rms_energy,
                }
            }
            Err(err) => {
                self.consecutive_errors = self.consecutive_errors.saturating_add(1);
                tracing::warn!(
                    consecutive_errors = self.consecutive_errors,
                    error = %err,
                    "Silero VAD frame inference failed; failing closed as non-speech"
                );
                VadDecision {
                    is_speech: false,
                    confidence: 0.0,
                    rms_energy,
                }
            }
        }
    }

    fn reset(&mut self) {
        self.context.fill(0.0);
        self.state.fill(0.0);
        self.input_buf.fill(0.0);
        self.consecutive_errors = 0;
        self.backend.reset();
    }
}

/// Resolve verified local paths for Silero VAD v5 weights and ONNX Runtime dylib.
pub fn resolve_silero_asset_paths(assets: &VoiceAssetManager) -> Result<SileroAssetPaths, String> {
    let model_path = match assets.status(SILERO_VAD_V5_ASSET_ID, true) {
        Ok(AssetInstallStatus::Installed {
            path,
            verified: true,
            ..
        }) => path,
        Ok(AssetInstallStatus::NotInstalled) => {
            return Err(format!(
                "Silero VAD model '{SILERO_VAD_V5_ASSET_ID}' is not installed"
            ));
        }
        Ok(AssetInstallStatus::Corrupted { reason, .. }) => {
            return Err(format!(
                "Silero VAD model '{SILERO_VAD_V5_ASSET_ID}' failed integrity check: {reason}"
            ));
        }
        Ok(AssetInstallStatus::Installed {
            verified: false, ..
        }) => {
            return Err(format!(
                "Silero VAD model '{SILERO_VAD_V5_ASSET_ID}' could not be verified"
            ));
        }
        Err(err) => {
            return Err(format!(
                "Silero VAD model '{SILERO_VAD_V5_ASSET_ID}' is unavailable: {err}"
            ));
        }
    };

    let ort_dylib_path = resolve_ort_dylib_path(assets)?;
    Ok(SileroAssetPaths {
        model_path,
        ort_dylib_path,
    })
}

/// Resolved source of the ONNX Runtime shared library, used by diagnostics and Settings UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OrtRuntimeSource {
    Asset {
        path: PathBuf,
        loaded: bool,
    },
    EnvOverride {
        path: PathBuf,
        loaded: bool,
    },
    Invalid {
        source: &'static str,
        detail: String,
    },
    Missing(String),
}

/// Returns true iff `ensure_ort_initialized` has already loaded the runtime at `path`.
pub(crate) fn is_ort_runtime_loaded_for(path: &Path) -> bool {
    let loaded_path = {
        let guard = ORT_ENV_STATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(loaded) = guard.as_ref() else {
            return false;
        };
        loaded.dylib_path.clone()
    };
    if loaded_path == path {
        return true;
    }
    matches!(
        (
            std::fs::canonicalize(&loaded_path),
            std::fs::canonicalize(path)
        ),
        (Ok(a), Ok(b)) if a == b
    )
}

/// Pure-Rust binary header check ensuring a candidate ONNX Runtime library matches
/// the current host OS and CPU architecture before attempting dynamic load.
pub(crate) fn verify_shared_library_for_host(path: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|err| {
        format!(
            "Cannot open ONNX Runtime library '{}': {err}",
            path.display()
        )
    })?;
    let mut header = vec![0u8; 4096];
    let n = file.read(&mut header).map_err(|err| {
        format!(
            "Cannot read ONNX Runtime library '{}': {err}",
            path.display()
        )
    })?;
    header.truncate(n);
    verify_shared_library_header_for_target(&header, std::env::consts::OS, std::env::consts::ARCH)
        .map_err(|reason| {
            format!(
                "ONNX Runtime library '{}' is incompatible: {reason}",
                path.display()
            )
        })
}

pub(crate) fn verify_shared_library_header_for_target(
    bytes: &[u8],
    target_os: &str,
    target_arch: &str,
) -> Result<(), String> {
    match target_os {
        "macos" => {
            if bytes.len() < 8 {
                return Err("file is too small to be a Mach-O dynamic library".into());
            }
            let expected_cpu: u32 = match target_arch {
                "aarch64" => 0x0100_000C, // CPU_TYPE_ARM64
                "x86_64" => 0x0100_0007,  // CPU_TYPE_X86_64
                other => return Err(format!("unsupported macOS architecture '{other}'")),
            };
            let magic_le = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
            let magic_be = u32::from_be_bytes(bytes[0..4].try_into().unwrap());
            if magic_le == 0xFEED_FACF {
                if bytes.len() < 16 {
                    return Err("file is too small to contain a Mach-O header".into());
                }
                let cputype = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
                if cputype != expected_cpu {
                    return Err(format!(
                        "Mach-O architecture mismatch (expected {target_arch}, got cputype 0x{cputype:08x})"
                    ));
                }
                let filetype = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
                if filetype != 6 {
                    return Err(format!(
                        "Mach-O binary is not a dynamic library (filetype={filetype}, expected MH_DYLIB=6)"
                    ));
                }
                return Ok(());
            }
            if magic_be == 0xCAFE_BABE || magic_be == 0xCAFE_BABF {
                let nfat = u32::from_be_bytes(bytes[4..8].try_into().unwrap()) as usize;
                if nfat == 0 || nfat > 16 {
                    return Err(format!(
                        "Universal Mach-O has invalid slice count (nfat={nfat})"
                    ));
                }
                let entry_size = if magic_be == 0xCAFE_BABF { 32 } else { 20 };
                for idx in 0..nfat {
                    let offset = 8 + idx * entry_size;
                    if offset + 4 > bytes.len() {
                        break;
                    }
                    let cputype = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap());
                    if cputype == expected_cpu {
                        return Ok(());
                    }
                }
                return Err(format!(
                    "Universal Mach-O library does not contain a {target_arch} slice"
                ));
            }
            Err("not a valid 64-bit Mach-O library".into())
        }
        "linux" => {
            if bytes.len() < 20 || &bytes[0..4] != b"\x7FELF" {
                return Err("not a valid ELF shared library".into());
            }
            if bytes[4] != 2 || bytes[5] != 1 {
                return Err("ELF library must be 64-bit little-endian".into());
            }
            let e_type = u16::from_le_bytes(bytes[16..18].try_into().unwrap());
            if e_type != 3 {
                return Err(format!("ELF file is not a shared object (e_type={e_type})"));
            }
            let e_machine = u16::from_le_bytes(bytes[18..20].try_into().unwrap());
            let expected_machine: u16 = match target_arch {
                "x86_64" => 62,   // EM_X86_64
                "aarch64" => 183, // EM_AARCH64
                other => return Err(format!("unsupported Linux architecture '{other}'")),
            };
            if e_machine != expected_machine {
                return Err(format!(
                    "ELF architecture mismatch (expected {target_arch}, got e_machine={e_machine})"
                ));
            }
            Ok(())
        }
        "windows" => {
            if bytes.len() < 64 || &bytes[0..2] != b"MZ" {
                return Err("not a valid PE DLL".into());
            }
            let pe_offset = u32::from_le_bytes(bytes[60..64].try_into().unwrap()) as usize;
            if pe_offset
                .checked_add(24)
                .is_none_or(|end| end > bytes.len())
            {
                return Err("PE header offset out of bounds".into());
            }
            if &bytes[pe_offset..pe_offset + 4] != b"PE\0\0" {
                return Err("missing PE signature".into());
            }
            let machine =
                u16::from_le_bytes(bytes[pe_offset + 4..pe_offset + 6].try_into().unwrap());
            let expected_machine: u16 = match target_arch {
                "x86_64" => 0x8664,  // IMAGE_FILE_MACHINE_AMD64
                "aarch64" => 0xAA64, // IMAGE_FILE_MACHINE_ARM64
                other => return Err(format!("unsupported Windows architecture '{other}'")),
            };
            if machine != expected_machine {
                return Err(format!(
                    "PE architecture mismatch (expected {target_arch}, got machine=0x{machine:04x})"
                ));
            }
            let characteristics =
                u16::from_le_bytes(bytes[pe_offset + 22..pe_offset + 24].try_into().unwrap());
            if characteristics & 0x2000 == 0 {
                return Err("PE binary is not a DLL".into());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn inspect_ort_runtime_from_status(
    asset_status: Option<&Result<AssetInstallStatus, String>>,
    verify_hash: bool,
) -> OrtRuntimeSource {
    if let Some(status) = asset_status {
        match status {
            Ok(AssetInstallStatus::Installed { path, verified, .. }) => {
                if verify_hash && !*verified {
                    return OrtRuntimeSource::Invalid {
                        source: "asset",
                        detail: format!(
                            "ONNX Runtime asset '{ONNX_RUNTIME_ASSET_ID}' could not be verified"
                        ),
                    };
                }
                match verify_shared_library_for_host(path) {
                    Ok(()) => {
                        let loaded = is_ort_runtime_loaded_for(path);
                        return OrtRuntimeSource::Asset {
                            path: path.clone(),
                            loaded,
                        };
                    }
                    Err(reason) => {
                        return OrtRuntimeSource::Invalid {
                            source: "asset",
                            detail: reason,
                        };
                    }
                }
            }
            Ok(AssetInstallStatus::Corrupted { reason, .. }) => {
                return OrtRuntimeSource::Invalid {
                    source: "asset",
                    detail: format!(
                        "ONNX Runtime asset '{ONNX_RUNTIME_ASSET_ID}' failed integrity check: {reason}"
                    ),
                };
            }
            Err(err) => {
                return OrtRuntimeSource::Invalid {
                    source: "asset",
                    detail: format!(
                        "ONNX Runtime asset '{ONNX_RUNTIME_ASSET_ID}' status check failed: {err}"
                    ),
                };
            }
            Ok(AssetInstallStatus::NotInstalled) => {}
        }
    }

    if let Some(env_path) = std::env::var_os("ORT_DYLIB_PATH")
        && !env_path.is_empty()
    {
        let candidate = PathBuf::from(env_path);
        if !candidate.is_file() {
            return OrtRuntimeSource::Invalid {
                source: "env_override",
                detail: format!(
                    "ORT_DYLIB_PATH does not point to an existing file: {}",
                    candidate.display()
                ),
            };
        }
        return match verify_shared_library_for_host(&candidate) {
            Ok(()) => {
                let loaded = is_ort_runtime_loaded_for(&candidate);
                OrtRuntimeSource::EnvOverride {
                    path: candidate,
                    loaded,
                }
            }
            Err(reason) => OrtRuntimeSource::Invalid {
                source: "env_override",
                detail: reason,
            },
        };
    }

    OrtRuntimeSource::Missing(format!(
        "ONNX Runtime shared library ('{ONNX_RUNTIME_ASSET_ID}' asset or ORT_DYLIB_PATH) is not installed"
    ))
}

pub(crate) fn inspect_ort_runtime(
    assets: Option<&VoiceAssetManager>,
    verify_hash: bool,
) -> OrtRuntimeSource {
    let status = assets.and_then(|mgr| {
        mgr.catalog().get(ONNX_RUNTIME_ASSET_ID).map(|_| {
            mgr.status(ONNX_RUNTIME_ASSET_ID, verify_hash)
                .map_err(|err| err.to_string())
        })
    });
    inspect_ort_runtime_from_status(status.as_ref(), verify_hash)
}

pub(crate) fn resolve_ort_dylib_path(assets: &VoiceAssetManager) -> Result<PathBuf, String> {
    resolve_ort_dylib_path_with_verification(assets, true)
}

pub(crate) fn resolve_ort_dylib_path_with_verification(
    assets: &VoiceAssetManager,
    verify_hash: bool,
) -> Result<PathBuf, String> {
    match inspect_ort_runtime(Some(assets), verify_hash) {
        OrtRuntimeSource::Asset { path, .. } | OrtRuntimeSource::EnvOverride { path, .. } => {
            Ok(path)
        }
        OrtRuntimeSource::Invalid { detail, .. } | OrtRuntimeSource::Missing(detail) => Err(detail),
    }
}

/// Select the best available `VadDetector` according to `policy`, transparently
/// reporting whether Silero VAD v5 or `EnergyVadDetector` fallback is active.
pub fn resolve_vad_detector(
    vad_config: &VadConfig,
    silero_threshold: Option<f32>,
    policy: VadSelectionPolicy,
    assets: Option<&VoiceAssetManager>,
) -> Result<ResolvedVad, VoiceError> {
    resolve_vad_detector_with_loader(vad_config, silero_threshold, policy, assets, |paths, th| {
        SileroVadDetector::from_paths(paths, th).map(|d| Box::new(d) as Box<dyn VadDetector>)
    })
}

/// Testable factory variant allowing callers/tests to inject a custom Silero loader.
pub fn resolve_vad_detector_with_loader<F>(
    vad_config: &VadConfig,
    silero_threshold: Option<f32>,
    policy: VadSelectionPolicy,
    assets: Option<&VoiceAssetManager>,
    load_silero: F,
) -> Result<ResolvedVad, VoiceError>
where
    F: FnOnce(&SileroAssetPaths, f32) -> Result<Box<dyn VadDetector>, VoiceError>,
{
    vad_config.validate()?;
    let effective_silero_threshold = silero_threshold.unwrap_or(DEFAULT_SILERO_SPEECH_THRESHOLD);
    validate_silero_threshold(effective_silero_threshold)?;

    if policy == VadSelectionPolicy::ForceEnergy {
        let energy = EnergyVadDetector::from_config(vad_config)?;
        return Ok(ResolvedVad {
            info: ActiveVadInfo {
                backend: VadBackendKind::EnergyFallback,
                frame_samples: energy.frame_samples(),
                speech_threshold: vad_config.speech_threshold,
                fallback_reason: None,
            },
            detector: Box::new(energy),
        });
    }

    let silero_attempt: Result<Box<dyn VadDetector>, String> = match assets {
        Some(manager) => match resolve_silero_asset_paths(manager) {
            Ok(paths) => load_silero(&paths, effective_silero_threshold)
                .map_err(|err| format!("Silero VAD initialization failed: {err}")),
            Err(reason) => Err(reason),
        },
        None => Err("Voice asset manager was not configured for Silero VAD".into()),
    };

    match silero_attempt {
        Ok(detector) => {
            let frame_samples = detector.frame_samples();
            Ok(ResolvedVad {
                detector,
                info: ActiveVadInfo {
                    backend: VadBackendKind::SileroV5,
                    frame_samples,
                    speech_threshold: effective_silero_threshold,
                    fallback_reason: None,
                },
            })
        }
        Err(reason) => match policy {
            VadSelectionPolicy::RequireSilero => Err(VoiceError::Backend(reason)),
            VadSelectionPolicy::AutoPreferSilero => {
                tracing::info!(
                    reason = %reason,
                    "Silero VAD unavailable; falling back to EnergyVadDetector"
                );
                let energy = EnergyVadDetector::from_config(vad_config)?;
                Ok(ResolvedVad {
                    info: ActiveVadInfo {
                        backend: VadBackendKind::EnergyFallback,
                        frame_samples: energy.frame_samples(),
                        speech_threshold: vad_config.speech_threshold,
                        fallback_reason: Some(reason),
                    },
                    detector: Box::new(energy),
                })
            }
            VadSelectionPolicy::ForceEnergy => unreachable!(),
        },
    }
}

fn validate_silero_threshold(threshold: f32) -> Result<(), VoiceError> {
    if !threshold.is_finite() || !(0.0..=1.0).contains(&threshold) {
        return Err(VoiceError::InvalidConfig(
            "Silero VAD speech threshold must be finite and within [0.0, 1.0]".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::assets::{
        LocalFileAssetSource, VoiceAssetCatalog, VoiceAssetKind, VoiceAssetSpec,
    };
    use crate::dictation::vad::{EndpointEvent, EndpointReason, EndpointTracker};
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::sync::Arc;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    struct RecordingSileroBackend {
        calls: Vec<([f32; SILERO_V5_INPUT_LEN], [f32; SILERO_V5_STATE_LEN], i64)>,
        scripted_results: Vec<Result<f32, VoiceError>>,
        reset_count: usize,
    }

    impl RecordingSileroBackend {
        fn new(scripted_results: Vec<Result<f32, VoiceError>>) -> Self {
            Self {
                calls: Vec::new(),
                scripted_results,
                reset_count: 0,
            }
        }
    }

    impl SileroInferenceBackend for RecordingSileroBackend {
        fn infer_step(
            &mut self,
            input: &[f32; SILERO_V5_INPUT_LEN],
            state: &mut [f32; SILERO_V5_STATE_LEN],
            sample_rate: i64,
        ) -> Result<f32, VoiceError> {
            let idx = self.calls.len();
            self.calls.push((*input, *state, sample_rate));
            // Mutate hidden state deterministically so we can assert state carry & reset.
            state[0] = (idx + 1) as f32;
            state[SILERO_V5_STATE_LEN - 1] = -((idx + 1) as f32);
            self.scripted_results.get(idx).cloned().unwrap_or(Ok(0.0))
        }

        fn reset(&mut self) {
            self.reset_count += 1;
        }
    }

    #[test]
    fn silero_v5_contract_preserves_64_sample_context_lstm_state_and_reset() {
        let backend = RecordingSileroBackend::new(vec![
            Ok(0.85),
            Ok(0.20),
            Ok(f32::NAN),
            Err(VoiceError::Backend("transient ort error".into())),
            Ok(0.10),
            Ok(1.42),
        ]);
        let mut vad = SileroVadDetector::with_backend(backend, 0.5).unwrap();
        assert_eq!(vad.frame_samples(), SILERO_V5_FRAME_SAMPLES);

        // Frame 1: ramping PCM16 samples. Leading 64 context samples must be zero.
        let frame1: Vec<i16> = (0..512).map(|i| (i * 32) as i16).collect();
        let d1 = vad.detect(&frame1);
        assert!(d1.is_speech);
        assert!((d1.confidence - 0.85).abs() < 1e-6);

        // Frame 2: constant samples. Leading 64 context samples must equal tail of frame 1!
        let frame2 = vec![16_384i16; 512];
        let d2 = vad.detect(&frame2);
        assert!(!d2.is_speech);
        assert!((d2.confidence - 0.20).abs() < 1e-6);

        // Frame 3: NaN probability fails closed to 0.0.
        let d3 = vad.detect(&frame2);
        assert!(!d3.is_speech);
        assert_eq!(d3.confidence, 0.0);

        // Frame 4: backend error fails closed, increments consecutive_errors, and does NOT
        // advance rolling context (verified by feeding a distinct frame afterwards).
        let error_frame = vec![-24_000i16; 512];
        let d4 = vad.detect(&error_frame);
        assert!(!d4.is_speech);
        assert_eq!(d4.confidence, 0.0);
        assert_eq!(vad.consecutive_errors(), 1);

        // Next call after error must still receive frame2's context (0.5), NOT error_frame's.
        let _ = vad.detect(&frame2);
        let calls_after_err = &vad.backend().calls;
        assert_eq!(calls_after_err.len(), 5);
        for &sample in calls_after_err[4].0.iter().take(64) {
            assert!((sample - 0.5).abs() < 1e-6);
        }

        // Verify recorded inputs and state carry.
        {
            let calls = &vad.backend().calls;
            assert_eq!(calls.len(), 5);
            // Call 0: zero context, zero initial state, 16 kHz.
            assert_eq!(calls[0].2, 16_000);
            assert!(calls[0].0[..64].iter().all(|&v| v == 0.0));
            assert!(calls[0].1.iter().all(|&v| v == 0.0));

            // Call 1: context == last 64 samples of frame 1; state carried from call 0.
            for i in 0..64 {
                let expected = f32::from(frame1[512 - 64 + i]) / 32768.0;
                assert!((calls[1].0[i] - expected).abs() < 1e-6);
            }
            assert_eq!(calls[1].1[0], 1.0);
            assert_eq!(calls[1].1[SILERO_V5_STATE_LEN - 1], -1.0);
        }

        // Reset clears context, hidden state, and error counter.
        vad.reset();
        assert_eq!(vad.consecutive_errors(), 0);
        assert_eq!(vad.backend().reset_count, 1);

        // Call 4 (after reset): context & state must be zeroed again; >1.0 prob clamped to 1.0.
        let d5 = vad.detect(&frame2);
        assert!(d5.is_speech);
        assert_eq!(d5.confidence, 1.0);
        let after_reset = &vad.backend().calls[5];
        assert!(after_reset.0[..64].iter().all(|&v| v == 0.0));
        assert!(after_reset.1.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn silero_vad_with_endpoint_tracker_is_chunk_size_invariant() {
        struct EnergyProxySilero;
        impl SileroInferenceBackend for EnergyProxySilero {
            fn infer_step(
                &mut self,
                input: &[f32; SILERO_V5_INPUT_LEN],
                _state: &mut [f32; SILERO_V5_STATE_LEN],
                _sample_rate: i64,
            ) -> Result<f32, VoiceError> {
                let energy: f32 = input[64..].iter().map(|s| s * s).sum::<f32>() / 512.0;
                Ok(if energy.sqrt() >= 0.05 { 0.92 } else { 0.04 })
            }
        }

        let cfg = VadConfig {
            frame_duration_ms: 32,
            speech_threshold: 0.5,
            min_speech_ms: 64,
            silence_hangover_ms: 160,
            max_utterance_ms: 5_000,
        };
        let mut full_audio = Vec::new();
        full_audio.extend(vec![0i16; 1600]); // 100 ms silence
        full_audio.extend(vec![12_000i16; 6400]); // 400 ms speech
        full_audio.extend(vec![0i16; 4800]); // 300 ms silence

        let run_with_chunk_size = |chunk_size: usize| -> Vec<EndpointEvent> {
            let vad = SileroVadDetector::with_backend(EnergyProxySilero, 0.5).unwrap();
            let mut tracker = EndpointTracker::new(cfg.clone(), vad).unwrap();
            let mut events = Vec::new();
            for slice in full_audio.chunks(chunk_size) {
                events.extend(tracker.push_samples(slice));
            }
            if let Some(flushed) = tracker.flush() {
                events.push(flushed);
            }
            events
        };

        let ref_events = run_with_chunk_size(512);
        assert!(matches!(
            ref_events.as_slice(),
            [
                EndpointEvent::SpeechStarted { .. },
                EndpointEvent::EndpointReached {
                    reason: EndpointReason::SilenceHangover,
                    ..
                }
            ]
        ));
        for chunk_size in [113, 256, 320, 1000, 3333] {
            assert_eq!(
                run_with_chunk_size(chunk_size),
                ref_events,
                "Silero + EndpointTracker must be invariant to chunk size {chunk_size}"
            );
        }
    }

    #[tokio::test]
    async fn resolve_vad_degrades_gracefully_when_missing_or_corrupted_and_selects_silero_when_ready()
     {
        let root = TempDir::new().unwrap();
        let mirror = TempDir::new().unwrap();

        let model_bytes = b"synthetic-silero-model-bytes".repeat(16);
        let dylib_bytes = fake_valid_host_shared_library_bytes();
        let model_rel = "vad/silero-vad-v5/silero_vad.onnx";
        let dylib_rel = "runtime/libonnxruntime.dylib";

        fs::create_dir_all(mirror.path().join("vad/silero-vad-v5")).unwrap();
        fs::create_dir_all(mirror.path().join("runtime")).unwrap();
        fs::write(mirror.path().join(model_rel), &model_bytes).unwrap();
        fs::write(mirror.path().join(dylib_rel), &dylib_bytes).unwrap();

        let catalog = VoiceAssetCatalog::from_specs([
            VoiceAssetSpec {
                id: SILERO_VAD_V5_ASSET_ID.into(),
                kind: VoiceAssetKind::VadModel,
                display_name: "Silero VAD v5".into(),
                version: "5.1.2".into(),
                license: "MIT".into(),
                relative_path: model_rel.into(),
                download_url: "https://example.invalid/silero_vad.onnx".into(),
                sha256: hex::encode(Sha256::digest(&model_bytes)),
                expected_bytes: model_bytes.len() as u64,
                platform: None,
                archive_extract: None,
            },
            VoiceAssetSpec {
                id: ONNX_RUNTIME_ASSET_ID.into(),
                kind: VoiceAssetKind::OnnxRuntime,
                display_name: "ONNX Runtime".into(),
                version: "1.22.0".into(),
                license: "MIT".into(),
                relative_path: dylib_rel.into(),
                download_url: "https://example.invalid/libonnxruntime.dylib".into(),
                sha256: hex::encode(Sha256::digest(&dylib_bytes)),
                expected_bytes: dylib_bytes.len() as u64,
                platform: None,
                archive_extract: None,
            },
        ])
        .unwrap();

        let manager = VoiceAssetManager::new(
            root.path(),
            catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );
        let vad_cfg = VadConfig::default();

        // 1. Not installed yet -> AutoPreferSilero degrades cleanly to EnergyVadDetector.
        let degraded = resolve_vad_detector(
            &vad_cfg,
            None,
            VadSelectionPolicy::AutoPreferSilero,
            Some(&manager),
        )
        .unwrap();
        assert_eq!(degraded.info.backend, VadBackendKind::EnergyFallback);
        assert_eq!(degraded.info.frame_samples, vad_cfg.frame_samples());
        assert!(
            degraded
                .info
                .fallback_reason
                .as_deref()
                .unwrap_or_default()
                .contains("not installed")
        );

        // 2. RequireSilero fails closed when assets are absent.
        let err = resolve_vad_detector(
            &vad_cfg,
            None,
            VadSelectionPolicy::RequireSilero,
            Some(&manager),
        )
        .err()
        .expect("RequireSilero must fail when model is missing");
        assert_eq!(err.code(), "voice_backend_error");

        // 3. Install both assets -> verified paths resolved -> custom loader activates SileroV5.
        manager
            .install(SILERO_VAD_V5_ASSET_ID, CancellationToken::new(), None)
            .await
            .unwrap();
        manager
            .install(ONNX_RUNTIME_ASSET_ID, CancellationToken::new(), None)
            .await
            .unwrap();

        let resolved = resolve_vad_detector_with_loader(
            &vad_cfg,
            Some(0.6),
            VadSelectionPolicy::AutoPreferSilero,
            Some(&manager),
            |paths, threshold| {
                assert!(paths.model_path.exists());
                assert!(paths.ort_dylib_path.exists());
                let det = SileroVadDetector::with_backend(
                    RecordingSileroBackend::new(vec![]),
                    threshold,
                )?;
                Ok(Box::new(det))
            },
        )
        .unwrap();
        assert_eq!(resolved.info.backend, VadBackendKind::SileroV5);
        assert_eq!(resolved.info.frame_samples, SILERO_V5_FRAME_SAMPLES);
        assert_eq!(resolved.info.speech_threshold, 0.6);
        assert!(resolved.info.fallback_reason.is_none());

        // 4. Corrupt the installed model on disk -> integrity gate catches it and degrades cleanly.
        let model_path = manager
            .installed_path(SILERO_VAD_V5_ASSET_ID)
            .unwrap()
            .unwrap();
        let mut corrupted = model_bytes.clone();
        corrupted[0] ^= 0xAA;
        fs::write(&model_path, &corrupted).unwrap();

        let degraded_corrupt = resolve_vad_detector(
            &vad_cfg,
            None,
            VadSelectionPolicy::AutoPreferSilero,
            Some(&manager),
        )
        .unwrap();
        assert_eq!(
            degraded_corrupt.info.backend,
            VadBackendKind::EnergyFallback
        );
        assert!(
            degraded_corrupt
                .info
                .fallback_reason
                .as_deref()
                .unwrap_or_default()
                .contains("integrity check")
        );

        // 4b. Runtime asset status error (e.g. symlink / I/O failure) must preserve the real error
        //     instead of reporting "not installed" in both AutoPreferSilero and RequireSilero modes.
        fs::write(&model_path, &model_bytes).unwrap();
        let ort_path = manager
            .installed_path(ONNX_RUNTIME_ASSET_ID)
            .unwrap()
            .unwrap();
        fs::remove_file(&ort_path).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&model_path, &ort_path).unwrap();
            let degraded_rt = resolve_vad_detector(
                &vad_cfg,
                None,
                VadSelectionPolicy::AutoPreferSilero,
                Some(&manager),
            )
            .unwrap();
            let reason = degraded_rt
                .info
                .fallback_reason
                .as_deref()
                .unwrap_or_default();
            assert!(
                reason.contains("status check failed") && reason.contains("symlink"),
                "expected preserved runtime status error, got: {reason}"
            );

            let req_err = resolve_vad_detector(
                &vad_cfg,
                None,
                VadSelectionPolicy::RequireSilero,
                Some(&manager),
            )
            .err()
            .expect("RequireSilero must surface runtime status error");
            assert!(
                req_err.to_string().contains("status check failed")
                    && req_err.to_string().contains("symlink"),
                "expected preserved RequireSilero error, got: {req_err}"
            );
        }

        // 5. ForceEnergy never reports a fallback_reason.
        let forced = resolve_vad_detector(
            &vad_cfg,
            None,
            VadSelectionPolicy::ForceEnergy,
            Some(&manager),
        )
        .unwrap();
        assert_eq!(forced.info.backend, VadBackendKind::EnergyFallback);
        assert!(forced.info.fallback_reason.is_none());
    }

    #[test]
    fn silero_handles_empty_short_oversized_frames_and_invalid_ort_paths_fail_closed() {
        let backend = RecordingSileroBackend::new(vec![Ok(0.75), Ok(0.25), Ok(0.80)]);
        let mut vad = SileroVadDetector::with_backend(backend, 0.5).unwrap();

        // Empty, short, and oversized frames must never panic and zero-pad tails.
        let d_empty = vad.detect(&[]);
        assert!(d_empty.is_speech);
        assert_eq!(d_empty.rms_energy, 0.0);

        let d_short = vad.detect(&[16_384i16; 100]);
        assert!(!d_short.is_speech);
        let short_input = &vad.backend().calls[1].0;
        assert!(short_input[64 + 100..].iter().all(|&v| v == 0.0));

        let d_over = vad.detect(&[8_192i16; 1024]);
        assert!(d_over.is_speech);

        // Production OrtSileroBackend fails closed on missing or invalid non-dylib files
        // without poisoning process-global ORT_ENV_STATE.
        let dir = TempDir::new().unwrap();
        let fake_model = dir.path().join("silero_vad.onnx");
        let fake_dylib = dir.path().join("not_a_dylib.bin");
        fs::write(&fake_model, b"not-an-onnx-model").unwrap();
        fs::write(&fake_dylib, b"not-a-shared-library").unwrap();

        let err1 = OrtSileroBackend::load(&dir.path().join("missing.onnx"), &fake_dylib)
            .err()
            .expect("missing model must fail");
        assert_eq!(err1.code(), "voice_backend_error");

        let err2 = OrtSileroBackend::load(&fake_model, &fake_dylib)
            .err()
            .expect("invalid dylib must fail");
        assert_eq!(err2.code(), "voice_backend_error");
        // Verify ORT_ENV_STATE remained unpoisoned / unset after failed dlopen.
        assert!(ORT_ENV_STATE.lock().unwrap().is_none());
    }

    fn fake_valid_host_shared_library_bytes() -> Vec<u8> {
        #[cfg(target_os = "macos")]
        {
            let mut bytes = vec![0u8; 64];
            bytes[0..4].copy_from_slice(&0xFEED_FACFu32.to_le_bytes());
            #[cfg(target_arch = "aarch64")]
            let cpu: u32 = 0x0100_000C;
            #[cfg(target_arch = "x86_64")]
            let cpu: u32 = 0x0100_0007;
            bytes[4..8].copy_from_slice(&cpu.to_le_bytes());
            bytes[12..16].copy_from_slice(&6u32.to_le_bytes()); // MH_DYLIB
            bytes
        }
        #[cfg(target_os = "linux")]
        {
            let mut bytes = vec![0u8; 64];
            bytes[0..4].copy_from_slice(b"\x7FELF");
            bytes[4] = 2; // 64-bit
            bytes[5] = 1; // little-endian
            bytes[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
            #[cfg(target_arch = "x86_64")]
            let machine: u16 = 62;
            #[cfg(target_arch = "aarch64")]
            let machine: u16 = 183;
            bytes[18..20].copy_from_slice(&machine.to_le_bytes());
            bytes
        }
        #[cfg(target_os = "windows")]
        {
            let mut bytes = vec![0u8; 128];
            bytes[0..2].copy_from_slice(b"MZ");
            bytes[60..64].copy_from_slice(&64u32.to_le_bytes());
            bytes[64..68].copy_from_slice(b"PE\0\0");
            bytes[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
            bytes[86..88].copy_from_slice(&0x2000u16.to_le_bytes());
            bytes
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            vec![0u8; 64]
        }
    }

    #[test]
    fn shared_library_header_verification_accepts_matching_and_rejects_wrong_arch() {
        // Mach-O arm64 dylib vs x86_64 vs non-dylib executable (MH_EXECUTE=2)
        let mut macho_arm64 = vec![0u8; 32];
        macho_arm64[0..4].copy_from_slice(&0xFEED_FACFu32.to_le_bytes());
        macho_arm64[4..8].copy_from_slice(&0x0100_000Cu32.to_le_bytes());
        macho_arm64[12..16].copy_from_slice(&6u32.to_le_bytes()); // MH_DYLIB
        assert!(verify_shared_library_header_for_target(&macho_arm64, "macos", "aarch64").is_ok());
        assert!(verify_shared_library_header_for_target(&macho_arm64, "macos", "x86_64").is_err());
        macho_arm64[12..16].copy_from_slice(&2u32.to_le_bytes()); // MH_EXECUTE
        assert!(verify_shared_library_header_for_target(&macho_arm64, "macos", "aarch64").is_err());

        // Universal Fat Mach-O with arm64 + x86_64 slices, plus nfat == 0 and nfat > 16 rejection
        let mut fat = vec![0u8; 64];
        fat[0..4].copy_from_slice(&0xCAFE_BABEu32.to_be_bytes());
        fat[4..8].copy_from_slice(&2u32.to_be_bytes());
        fat[8..12].copy_from_slice(&0x0100_0007u32.to_be_bytes());
        fat[28..32].copy_from_slice(&0x0100_000Cu32.to_be_bytes());
        assert!(verify_shared_library_header_for_target(&fat, "macos", "aarch64").is_ok());
        assert!(verify_shared_library_header_for_target(&fat, "macos", "x86_64").is_ok());
        fat[4..8].copy_from_slice(&0u32.to_be_bytes());
        assert!(verify_shared_library_header_for_target(&fat, "macos", "aarch64").is_err());
        fat[4..8].copy_from_slice(&17u32.to_be_bytes());
        assert!(verify_shared_library_header_for_target(&fat, "macos", "aarch64").is_err());

        // ELF x86_64 vs aarch64
        let mut elf_x64 = vec![0u8; 32];
        elf_x64[0..4].copy_from_slice(b"\x7FELF");
        elf_x64[4] = 2;
        elf_x64[5] = 1;
        elf_x64[16..18].copy_from_slice(&3u16.to_le_bytes());
        elf_x64[18..20].copy_from_slice(&62u16.to_le_bytes());
        assert!(verify_shared_library_header_for_target(&elf_x64, "linux", "x86_64").is_ok());
        assert!(verify_shared_library_header_for_target(&elf_x64, "linux", "aarch64").is_err());
        assert!(verify_shared_library_header_for_target(&elf_x64, "macos", "aarch64").is_err());

        // PE x86_64 DLL vs non-DLL
        let mut pe_dll = vec![0u8; 128];
        pe_dll[0..2].copy_from_slice(b"MZ");
        pe_dll[60..64].copy_from_slice(&64u32.to_le_bytes());
        pe_dll[64..68].copy_from_slice(b"PE\0\0");
        pe_dll[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        pe_dll[86..88].copy_from_slice(&0x2000u16.to_le_bytes());
        assert!(verify_shared_library_header_for_target(&pe_dll, "windows", "x86_64").is_ok());
        assert!(verify_shared_library_header_for_target(&pe_dll, "windows", "aarch64").is_err());
        pe_dll[86..88].copy_from_slice(&0x0000u16.to_le_bytes());
        assert!(verify_shared_library_header_for_target(&pe_dll, "windows", "x86_64").is_err());

        // Garbage / text file rejected everywhere
        assert!(verify_shared_library_header_for_target(b"not a lib", "macos", "aarch64").is_err());
        assert!(verify_shared_library_header_for_target(b"not a lib", "linux", "x86_64").is_err());
        assert!(
            verify_shared_library_header_for_target(b"not a lib", "windows", "x86_64").is_err()
        );
    }

    #[test]
    fn lightweight_ort_inspection_skips_full_hash_while_verify_and_resolve_enforce_sha256() {
        use super::super::assets::{
            LocalFileAssetSource, VoiceAssetCatalog, VoiceAssetKind, VoiceAssetSpec,
        };
        use sha2::{Digest, Sha256};

        let root = tempfile::tempdir().unwrap();
        let mirror = tempfile::tempdir().unwrap();
        let mut original = fake_valid_host_shared_library_bytes();
        original.resize(8192, 0x11);
        let expected_sha256 = hex::encode(Sha256::digest(&original));

        let spec = VoiceAssetSpec {
            id: ONNX_RUNTIME_ASSET_ID.to_owned(),
            kind: VoiceAssetKind::OnnxRuntime,
            display_name: "Test ORT".to_owned(),
            version: "1.22.0".to_owned(),
            license: "MIT".to_owned(),
            relative_path: "runtime/libonnxruntime.test".to_owned(),
            download_url:
                "https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/test.tgz"
                    .to_owned(),
            expected_bytes: original.len() as u64,
            sha256: expected_sha256,
            platform: None,
            archive_extract: None,
        };
        let catalog = VoiceAssetCatalog::from_specs([spec]).unwrap();
        let manager = VoiceAssetManager::new(
            root.path(),
            catalog,
            Arc::new(LocalFileAssetSource::new(mirror.path())),
        );
        let target_path = manager.resolve_asset_path(ONNX_RUNTIME_ASSET_ID).unwrap();
        std::fs::create_dir_all(target_path.parent().unwrap()).unwrap();

        // Keep exact header and exact byte size, but alter interior payload bytes.
        let mut altered = original.clone();
        altered[4096] ^= 0xFF;
        std::fs::write(&target_path, &altered).unwrap();

        // Lightweight browsing/polling (verify_hash = false) checks size + header without hashing.
        let light = inspect_ort_runtime(Some(&manager), false);
        assert!(
            matches!(light, OrtRuntimeSource::Asset { loaded: false, .. }),
            "expected lightweight inspection to accept matching size + header, got {light:?}"
        );

        // Explicit verification (verify_hash = true) and actual load resolution must reject SHA-256 drift.
        let strict = inspect_ort_runtime(Some(&manager), true);
        assert!(
            matches!(strict, OrtRuntimeSource::Invalid { source: "asset", ref detail } if detail.contains("SHA-256")),
            "expected strict inspection to reject altered payload, got {strict:?}"
        );
        let load_err = resolve_ort_dylib_path(&manager).unwrap_err();
        assert!(
            load_err.contains("SHA-256"),
            "expected load-time resolve_ort_dylib_path to enforce SHA-256, got {load_err}"
        );
    }
}
