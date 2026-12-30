#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]
//! Offline track analysis for DjCraft.
//!
//! Given an audio file this crate produces everything a DJ deck needs to know before
//! the first beat plays:
//!
//! * decoded, engine-rate PCM ([`decode`])
//! * BPM, confidence and beat grid phase ([`bpm`]), and a variable beat grid for tracks whose
//!   tempo moves ([`tempo_track`], [`tempo_map`])
//! * musical key in standard and Camelot notation ([`key`])
//! * a colour waveform overview with low/mid/high energy per bin ([`waveform`])
//! * a loudness-based auto-gain value ([`loudness`])
//! * where the music starts and ends and where to mix in and out ([`mix_points`])
//!
//! All analysis runs off the audio thread, typically in a `rayon` pool.

#![forbid(unsafe_code)]
#![allow(clippy::needless_range_loop)]
#![warn(missing_docs)]

pub mod bars;
pub mod bpm;
pub mod decode;
pub mod downbeat;
pub mod key;
pub mod load;
pub mod loudness;
pub mod mix_points;
pub mod stems;
pub mod stft;
pub mod tempo_map;
pub mod tempo_track;
pub mod waveform;

use serde::{Deserialize, Serialize};
use std::path::Path;

pub use bars::{BarInfo, BarSource};
pub use bpm::BpmResult;
pub use decode::DecodedAudio;
pub use key::Key;
pub use mix_points::MixPoints;
pub use tempo_map::{TempoAnchor, TempoMap};
pub use waveform::WaveformSummary;

/// Everything we learn about a track from one analysis pass.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackAnalysis {
    /// Track duration in seconds.
    pub duration_secs: f64,
    /// Sample rate of the decoded file.
    pub sample_rate: u32,
    /// Detected tempo (beats per minute), if the detector was confident enough.
    pub bpm: Option<f32>,
    /// Detector confidence in `0.0..=1.0`.
    pub bpm_confidence: f32,
    /// Position of the first beat in seconds (beat grid anchor).
    pub first_beat_secs: f64,
    /// Detected musical key.
    pub key: Option<Key>,
    /// Suggested gain in dB so that tracks play at a consistent loudness.
    pub gain_db: f32,
    /// Integrated loudness in LUFS (EBU R128), if measurable.
    #[serde(default)]
    pub loudness_lufs: Option<f32>,
    /// Loudness range in LU (EBU Tech 3342), if measurable.
    #[serde(default)]
    pub loudness_range_lu: Option<f32>,
    /// True peak in dBTP, if the track is not digital silence.
    #[serde(default)]
    pub true_peak_dbtp: Option<f32>,
    /// Colour waveform overview.
    pub waveform: WaveformSummary,
    /// Variable beat grid, only when the tempo moves (then `bpm` is its dominant tempo and
    /// `first_beat_secs` its first beat). `None`: the grid is `bpm` from `first_beat_secs`.
    #[serde(default)]
    pub tempo_map: Option<TempoMap>,
    /// Bar structure of the grid (which beat is beat 1, beats per bar, phrase length). Absent in
    /// analyses from before bars were analysed; those read as "first beat, 4/4, guessed".
    #[serde(default)]
    pub bars: Option<BarInfo>,
    /// Audible start and end, fade-out and suggested mix points (automix). Absent in analyses
    /// from before mix points were measured.
    #[serde(default)]
    pub mix_points: Option<MixPoints>,
}

impl TrackAnalysis {
    /// The beat grid: the variable map, or the constant one from `bpm` and `first_beat_secs`.
    pub fn grid(&self) -> Option<TempoMap> {
        let bars = self.bars.unwrap_or_default();
        match &self.tempo_map {
            Some(m) if self.bars.is_none() => Some(m.clone()),
            Some(m) => Some(m.clone().with_bars(bars)),
            None => self
                .bpm
                .and_then(|b| TempoMap::constant(b as f64, self.first_beat_secs))
                .map(|m| m.with_bars(bars)),
        }
    }
}

/// Errors from analysis.
#[derive(Debug, thiserror::Error)]
pub enum AnalysisError {
    /// Decoding failed.
    #[error("decode error: {0}")]
    Decode(#[from] decode::DecodeError),
    /// The file produced no audio.
    #[error("file contains no audio")]
    Empty,
}

/// Stereo samples analysed at a time (about 6 s): enough work to share between threads.
const BLOCK_SAMPLES: usize = 1 << 19;

/// Analyse the decoded audio (does not touch the filesystem).
pub fn analyze_audio(audio: &DecodedAudio) -> Result<TrackAnalysis, AnalysisError> {
    let mut a = Analyzer::new(audio.sample_rate);
    for block in audio.samples.chunks(BLOCK_SAMPLES) {
        a.block(block);
    }
    a.finish()
}

/// The analysis of audio that arrives block by block, so that a long file is never whole in
/// memory: what stays is a signal at about 11 kHz for the bars and a few numbers per second.
pub(crate) struct Analyzer {
    sample_rate: u32,
    frames: usize,
    mono: Vec<f32>,
    onsets: bpm::OnsetEnvelope,
    chroma: key::Chroma,
    wave: waveform::Summarizer,
    loudness: loudness::LoudnessMeter,
    decimated: downbeat::Decimated,
    levels: mix_points::Levels,
}

impl Analyzer {
    fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            frames: 0,
            mono: Vec::new(),
            onsets: bpm::OnsetEnvelope::new(sample_rate),
            chroma: key::Chroma::new(sample_rate),
            wave: waveform::Summarizer::new(sample_rate, waveform::DEFAULT_BINS_PER_SECOND),
            loudness: loudness::LoudnessMeter::new(sample_rate),
            decimated: downbeat::Decimated::new(sample_rate),
            levels: mix_points::Levels::new(1, sample_rate),
        }
    }

    /// Analyse the next interleaved stereo samples (whole frames).
    fn block(&mut self, stereo: &[f32]) {
        let Self { frames, mono, onsets, chroma, wave, loudness, decimated, levels, .. } = self;
        *frames += stereo.len() / 2;
        mono.clear();
        mono.extend(stereo.as_chunks::<2>().0.iter().map(|f| 0.5 * (f[0] + f[1])));
        let mono = mono.as_slice();
        // Run the independent analyses in parallel.
        rayon::join(
            || rayon::join(|| onsets.push(mono), || chroma.push(mono)),
            || {
                rayon::join(
                    || wave.push(stereo),
                    || {
                        rayon::join(
                            || loudness.push(stereo),
                            || {
                                decimated.push(mono);
                                levels.push(mono);
                            },
                        )
                    },
                )
            },
        );
    }

    fn finish(self) -> Result<TrackAnalysis, AnalysisError> {
        if self.frames == 0 {
            return Err(AnalysisError::Empty);
        }
        let sr = self.sample_rate;
        let duration_secs = self.frames as f64 / f64::from(sr);
        let (bpm_res, map) = tempo(self.onsets, sr);
        let key_res = key::key_from_chroma(&self.chroma.finish());
        let (wave, loud) = (self.wave.finish(), self.loudness.finish());

        let confident = bpm_res.confidence >= bpm::MIN_CONFIDENCE;
        // A variable grid replaces the single number by its dominant tempo and first beat.
        let variable = map.filter(|m| confident && m.is_variable());
        let (bpm, first_beat_secs) = match &variable {
            Some(m) => (Some(m.dominant_bpm(duration_secs) as f32), m.first_beat_secs()),
            None => (confident.then_some(bpm_res.bpm), bpm_res.first_beat_secs),
        };
        // Which beat starts a bar: only with a tempo, and only reported as detected when sure.
        let grid = match &variable {
            Some(m) => Some(m.clone()),
            None => bpm.and_then(|b| TempoMap::constant(f64::from(b), first_beat_secs)),
        };
        let bars = grid.as_ref().map(|g| downbeat::estimate_decimated(&self.decimated, g).bars);
        let variable = match (variable, &bars) {
            (Some(m), Some(b)) => Some(m.with_bars(*b)),
            (m, _) => m,
        };
        // Automix: where the track starts and ends, aligned to the grid with its bars.
        let mix_grid = match (&variable, grid, &bars) {
            (Some(m), _, _) => Some(m.clone()),
            (None, Some(g), Some(b)) => Some(g.with_bars(*b)),
            (None, g, _) => g,
        };
        let mix_points = self.levels.finish(mix_grid.as_ref());
        Ok(TrackAnalysis {
            duration_secs,
            sample_rate: sr,
            bpm,
            bpm_confidence: bpm_res.confidence,
            first_beat_secs,
            key: key_res,
            gain_db: loudness::auto_gain_from_report(&loud).unwrap_or(0.0),
            loudness_lufs: loud.integrated_lufs,
            loudness_range_lu: loud.range_lu,
            true_peak_dbtp: loud.true_peak_dbtp,
            waveform: wave,
            tempo_map: variable,
            bars,
            mix_points,
        })
    }
}

/// Global tempo and, when the tempo moves, the variable grid (one onset envelope for both).
fn tempo(onsets: bpm::OnsetEnvelope, sr: u32) -> (BpmResult, Option<TempoMap>) {
    let (env, fps) = onsets.finish();
    let global = bpm::detect_from_envelope(&env, fps, sr);
    let map = if global.confidence >= bpm::MIN_CONFIDENCE {
        tempo_track::grid(&env, fps, sr, &global, tempo_track::GridMode::Auto)
    } else {
        None
    };
    (global, map)
}

/// Collects decoded audio into blocks and analyses them.
#[derive(Default)]
struct FileAnalysis {
    pending: Vec<f32>,
    analyzer: Option<Analyzer>,
    /// The file changed its sample rate on the way.
    rate_changed: bool,
}

impl decode::Sink for FileAnalysis {
    fn push(&mut self, stereo: &[f32], sample_rate: u32) -> bool {
        let analyzer = self.analyzer.get_or_insert_with(|| Analyzer::new(sample_rate));
        if analyzer.sample_rate != sample_rate {
            self.rate_changed = true;
            return false;
        }
        self.pending.extend_from_slice(stereo);
        if self.pending.len() >= BLOCK_SAMPLES {
            analyzer.block(&self.pending);
            self.pending.clear();
        }
        true
    }
}

/// Decode and analyse a file, without holding all its audio in memory.
pub fn analyze_file(path: &Path) -> Result<TrackAnalysis, AnalysisError> {
    let file = decode::decode_into(path, FileAnalysis::default)?;
    if file.rate_changed {
        // Rare and odd: analyse it as a deck plays it.
        return analyze_audio(&decode::decode_file(path)?);
    }
    let mut analyzer = file.analyzer.ok_or(AnalysisError::Empty)?;
    analyzer.block(&file.pending);
    analyzer.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyze_synthetic_track() {
        // 128 BPM click track with a C major pad underneath.
        let sr = 44_100u32;
        let secs = 20.0;
        let frames = (sr as f64 * secs) as usize;
        let beat = sr as f64 * 60.0 / 128.0;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            // C major pad with the root in the bass (as a real track would have).
            let pad = 0.2 * (2.0 * std::f32::consts::PI * 130.81 * t).sin()
                + 0.12 * (2.0 * std::f32::consts::PI * 261.63 * t).sin()
                + 0.08 * (2.0 * std::f32::consts::PI * 329.63 * t).sin()
                + 0.1 * (2.0 * std::f32::consts::PI * 392.0 * t).sin();
            let since_beat = (i as f64) % beat;
            let click = if since_beat < 400.0 {
                let env = 1.0 - since_beat as f32 / 400.0;
                env * (2.0 * std::f32::consts::PI * 2_000.0 * t).sin() * 0.8
            } else {
                0.0
            };
            let s = pad + click;
            samples.push(s);
            samples.push(s);
        }
        let audio = DecodedAudio { samples, sample_rate: sr };
        let a = analyze_audio(&audio).unwrap();
        let bpm = a.bpm.expect("bpm detected");
        assert!((bpm - 128.0).abs() < 0.6, "bpm {bpm}");
        assert_eq!(a.key, Some(Key::new(0, false)), "key {:?}", a.key);
        assert!(a.first_beat_secs >= 0.0 && a.first_beat_secs < 0.5, "first beat {}", a.first_beat_secs);
        assert!(!a.waveform.low.is_empty());
    }

    /// How the audio is cut into blocks must not change any result.
    #[test]
    fn block_sizes_do_not_change_the_analysis() {
        let sr = 22_050u32;
        let mut seed = 1u32;
        let samples: Vec<f32> = (0..sr as usize * 16)
            .flat_map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let t = i as f32 / sr as f32;
                let level = if t < 2.0 { t / 2.0 } else { 1.0 };
                let since_beat = i % (sr as usize / 2);
                let noise = (seed >> 16) as f32 / 65_536.0 - 0.5;
                let hit = if since_beat < 900 { noise * (1.0 - since_beat as f32 / 900.0) } else { 0.0 };
                let tone = 0.2 * (2.0 * std::f32::consts::PI * 220.0 * t).sin();
                [level * (hit + tone), level * (hit - 0.5 * tone)]
            })
            .collect();
        let analyse = |sizes: &[usize]| {
            let mut a = Analyzer::new(sr);
            let mut rest = samples.as_slice();
            for frames in sizes.iter().cycle() {
                let (block, tail) = rest.split_at((frames * 2).min(rest.len()));
                a.block(block);
                rest = tail;
                if rest.is_empty() {
                    break;
                }
            }
            a.finish().unwrap()
        };
        let whole = analyse(&[samples.len()]);
        assert!(whole.bpm.is_some() && whole.loudness_lufs.is_some() && whole.mix_points.is_some());
        assert_eq!(analyse(&[1, 0, 777, 4_096, 30_011]), whole);
    }
}
