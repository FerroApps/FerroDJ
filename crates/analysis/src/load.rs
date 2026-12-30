//! Decoding a file for playing it: resampled, and analysed if asked, while it decodes, so that the
//! memory needed is the playable audio and not several copies of the track.

use crate::decode::{self, Sink};
use crate::{mix_points, AnalysisError, Analyzer, MixPoints, TrackAnalysis, BLOCK_SAMPLES};
use djcraft_dsp::resample::StereoResampler;
use std::path::Path;

/// A file decoded for playing.
#[derive(Debug)]
pub struct LoadedAudio {
    /// Interleaved stereo at the rate that was asked for.
    pub samples: Vec<f32>,
    /// The file's own sample rate.
    pub source_rate: u32,
    /// Duration in seconds.
    pub duration_secs: f64,
    /// The analysis, if it was asked for.
    pub analysis: Option<TrackAnalysis>,
    /// Mix points without a beat grid, if no analysis was asked for.
    pub mix_points: Option<MixPoints>,
}

/// Decode `path` at `rate`, analysing it on the way if `analyse`.
pub fn load_file(path: &Path, rate: u32, analyse: bool) -> Result<LoadedAudio, AnalysisError> {
    let load = decode::decode_into(path, || Load::new(rate, analyse))?;
    if !load.rate_changed {
        return load.finish();
    }
    // The sample rate changes within the file (rare): the whole file counts as its last rate.
    let audio = decode::decode_file(path)?;
    let mut load = Load::new(rate, analyse);
    load.push(&audio.samples, audio.sample_rate);
    load.finish()
}

struct Load {
    rate: u32,
    analyse: bool,
    claimed: usize,
    frames: usize,
    /// Source samples waiting to fill a block.
    pending: Vec<f32>,
    stages: Option<Stages>,
    rate_changed: bool,
    samples: Vec<f32>,
}

/// What every block goes through, made once the file's rate is known.
struct Stages {
    source_rate: u32,
    resampler: StereoResampler,
    study: Study,
}

enum Study {
    Full(Box<Analyzer>),
    MixPoints(mix_points::Levels),
}

impl Load {
    fn new(rate: u32, analyse: bool) -> Self {
        Self {
            rate,
            analyse,
            claimed: 0,
            frames: 0,
            pending: Vec::new(),
            stages: None,
            rate_changed: false,
            samples: Vec::new(),
        }
    }

    fn finish(mut self) -> Result<LoadedAudio, AnalysisError> {
        let mut stages = self.stages.ok_or(AnalysisError::Empty)?;
        stages.block(&self.pending, &mut self.samples);
        let Stages { source_rate, resampler, study } = stages;
        resampler.finish(&mut self.samples);
        // Without a length up front the buffer grew by doubling, and a deck keeps it.
        self.samples.shrink_to_fit();
        let (analysis, mix_points) = match study {
            Study::Full(a) => (Some(a.finish()?), None),
            Study::MixPoints(l) => (None, l.finish(None)),
        };
        Ok(LoadedAudio {
            samples: self.samples,
            source_rate,
            duration_secs: self.frames as f64 / f64::from(source_rate),
            analysis,
            mix_points,
        })
    }
}

impl Stages {
    fn block(&mut self, stereo: &[f32], out: &mut Vec<f32>) {
        let Self { resampler, study, .. } = self;
        rayon::join(
            || resampler.push(stereo, out),
            || match study {
                Study::Full(a) => a.block(stereo),
                Study::MixPoints(l) => l.push(stereo),
            },
        );
    }
}

impl Sink for Load {
    fn reserve(&mut self, samples: usize) {
        self.claimed = samples;
    }

    fn push(&mut self, stereo: &[f32], sample_rate: u32) -> bool {
        let stages = self.stages.get_or_insert_with(|| {
            let resampler = StereoResampler::new(sample_rate, self.rate);
            self.samples.reserve_exact(2 * resampler.output_frames(self.claimed / 2));
            let study = if self.analyse {
                Study::Full(Box::new(Analyzer::new(sample_rate)))
            } else {
                Study::MixPoints(mix_points::Levels::new(2, sample_rate))
            };
            Stages { source_rate: sample_rate, resampler, study }
        });
        if stages.source_rate != sample_rate {
            self.rate_changed = true;
            return false;
        }
        self.frames += stereo.len() / 2;
        self.pending.extend_from_slice(stereo);
        if self.pending.len() >= BLOCK_SAMPLES {
            stages.block(&self.pending, &mut self.samples);
            self.pending.clear();
        }
        true
    }
}
