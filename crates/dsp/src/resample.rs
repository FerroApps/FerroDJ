//! Offline high-quality resampling (used when loading tracks whose rate differs
//! from the engine rate). Not for use on the audio thread.

use rubato::{Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};

/// Input frames resampled at a time.
const CHUNK: usize = 4096;

/// Resample interleaved stereo audio from `from_rate` to `to_rate` using a
/// windowed-sinc resampler. Returns interleaved stereo.
pub fn resample_stereo(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    let mut out = Vec::new();
    let mut rs = StereoResampler::new(from_rate, to_rate);
    rs.push(input, &mut out);
    rs.finish(&mut out);
    out
}

/// [`resample_stereo`] for audio that arrives in pieces of whole frames: input and output never
/// have to be in memory together.
pub struct StereoResampler {
    /// `None`: the rates match (or the resampler cannot be built) and the audio passes through.
    inner: Option<SincFixedIn<f32>>,
    ratio: f64,
    /// Planar input waiting for a full chunk.
    pending: [Vec<f32>; 2],
    /// Frames taken in, frames given out, and output frames still to drop (the filter's delay).
    taken: usize,
    given: usize,
    skip: usize,
}

impl StereoResampler {
    /// A resampler from `from_rate` to `to_rate`.
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let ratio = to_rate as f64 / from_rate as f64;
        let inner = if from_rate == to_rate {
            None
        } else {
            SincFixedIn::<f32>::new(ratio, 1.0, params, CHUNK, 2).ok()
        };
        let skip = inner.as_ref().map_or(0, Resampler::output_delay);
        let pending = [Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK)];
        Self { inner, ratio, pending, taken: 0, given: 0, skip }
    }

    /// Output frames for `frames` input frames.
    pub fn output_frames(&self, frames: usize) -> usize {
        if self.inner.is_some() {
            (frames as f64 * self.ratio).round() as usize
        } else {
            frames
        }
    }

    /// Take `input` and append the output that is ready to `out`.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.inner.is_none() {
            out.extend_from_slice(input);
            return;
        }
        for f in input.as_chunks::<2>().0 {
            self.pending[0].push(f[0]);
            self.pending[1].push(f[1]);
            self.taken += 1;
            if self.pending[0].len() == CHUNK {
                self.chunk(out, usize::MAX);
            }
        }
    }

    /// End of the input: append the rest of the output.
    pub fn finish(mut self, out: &mut Vec<f32>) {
        let total = self.output_frames(self.taken);
        if self.inner.is_none() || self.taken == 0 {
            return;
        }
        if !self.pending[0].is_empty() {
            self.chunk(out, total);
        }
        // One more zero chunk so the sinc tail is emitted.
        self.chunk(out, total);
        // The chunks before may have given more than the input is long.
        out.truncate(out.len() - 2 * self.given.saturating_sub(total));
    }

    /// Resample the pending frames, filled up with silence, giving at most `total` frames in all.
    fn chunk(&mut self, out: &mut Vec<f32>, total: usize) {
        let Some(rs) = self.inner.as_mut() else { return };
        self.pending.iter_mut().for_each(|c| c.resize(CHUNK, 0.0));
        if let Ok(res) = rs.process(&self.pending, None) {
            if let [l, r] = res.as_slice() {
                let drop = self.skip.min(l.len());
                self.skip -= drop;
                for (l, r) in l.iter().zip(r).skip(drop).take(total.saturating_sub(self.given)) {
                    out.extend([*l, *r]);
                    self.given += 1;
                }
            }
        }
        self.pending.iter_mut().for_each(Vec::clear);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_preserves_duration_and_tone() {
        let from = 44_100u32;
        let to = 48_000u32;
        let n = 44_100;
        let input: Vec<f32> = (0..n)
            .flat_map(|i| {
                let s = (2.0 * std::f32::consts::PI * 1_000.0 * i as f32 / from as f32).sin();
                [s, s]
            })
            .collect();
        let out = resample_stereo(&input, from, to);
        let frames = out.len() / 2;
        assert!((frames as i64 - 48_000).abs() < 4, "frames {frames}");
        // Zero crossings per second should match 1 kHz tone (~2000 crossings).
        // Measure in the steady-state middle (skip sinc edge transients).
        let mut crossings = 0;
        for i in 4_001..frames - 4_000 {
            if (out[i * 2] >= 0.0) != (out[(i - 1) * 2] >= 0.0) {
                crossings += 1;
            }
        }
        let expected = 2000.0 * (frames - 8_000) as f32 / 48_000.0;
        assert!((crossings as f32 - expected).abs() < 12.0, "crossings {crossings} expected {expected}");
    }

    /// A track is resampled as it is decoded: the pieces it arrives in must not be audible.
    #[test]
    fn pieces_give_the_same_audio_as_the_whole() {
        let input: Vec<f32> = (0..30_000).map(|i| ((i * i) as f32 * 1e-4).sin()).collect();
        for to in [48_000, 32_000, 44_100] {
            let whole = resample_stereo(&input, 44_100, to);
            let (mut pieces, mut rs) = (Vec::new(), StereoResampler::new(44_100, to));
            let mut rest = input.as_slice();
            for frames in [1, 0, 700, 4_096, 5_001].into_iter().cycle() {
                let (piece, tail) = rest.split_at((frames * 2).min(rest.len()));
                rs.push(piece, &mut pieces);
                rest = tail;
                if rest.is_empty() {
                    break;
                }
            }
            rs.finish(&mut pieces);
            assert!(pieces == whole, "to {to} Hz: {} and {} samples", pieces.len(), whole.len());
        }
    }
}
