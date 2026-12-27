//! Colour waveform overview: per-bin low/mid/high band energy and peak.

use djcraft_dsp::biquad::{Biquad, BiquadCoeffs, FilterType};
use serde::{Deserialize, Serialize};

/// Default overview resolution (bins per second of audio).
pub const DEFAULT_BINS_PER_SECOND: u32 = 100;

/// Compact per-bin waveform data, each channel stored as `u8` (0..255).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WaveformSummary {
    /// Resolution.
    pub bins_per_second: u32,
    /// Low band (< 250 Hz) RMS, compressed.
    pub low: Vec<u8>,
    /// Mid band (250 Hz – 4 kHz) RMS, compressed.
    pub mid: Vec<u8>,
    /// High band (> 4 kHz) RMS, compressed.
    pub high: Vec<u8>,
    /// Absolute peak per bin.
    pub peak: Vec<u8>,
}

impl WaveformSummary {
    /// Number of bins.
    pub fn len(&self) -> usize {
        self.peak.len()
    }

    /// Whether no bins are present.
    pub fn is_empty(&self) -> bool {
        self.peak.is_empty()
    }

    /// Serialise to a compact byte blob (for the library database).
    pub fn to_bytes(&self) -> Vec<u8> {
        let n = self.len() as u32;
        let mut v = Vec::with_capacity(8 + self.len() * 4);
        v.extend_from_slice(&self.bins_per_second.to_le_bytes());
        v.extend_from_slice(&n.to_le_bytes());
        v.extend_from_slice(&self.low);
        v.extend_from_slice(&self.mid);
        v.extend_from_slice(&self.high);
        v.extend_from_slice(&self.peak);
        v
    }

    /// Parse from [`WaveformSummary::to_bytes`] output.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 {
            return None;
        }
        let bps = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
        let n = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
        if bytes.len() < 8 + n * 4 {
            return None;
        }
        let d = &bytes[8..];
        Some(Self {
            bins_per_second: bps,
            low: d[..n].to_vec(),
            mid: d[n..2 * n].to_vec(),
            high: d[2 * n..3 * n].to_vec(),
            peak: d[3 * n..4 * n].to_vec(),
        })
    }
}

#[inline]
fn compress(rms: f32) -> u8 {
    // Perceptual: sqrt compression of RMS (0..1) -> 0..255.
    (rms.clamp(0.0, 1.0).sqrt() * 255.0).round() as u8
}

/// Build a waveform overview from interleaved stereo samples.
pub fn summarize(stereo: &[f32], sample_rate: u32, bins_per_second: u32) -> WaveformSummary {
    let mut s = Summarizer::new(sample_rate, bins_per_second);
    s.push(stereo);
    s.finish()
}

/// [`summarize`] for audio that arrives in pieces of whole frames.
pub(crate) struct Summarizer {
    bin_frames: usize,
    lp: Biquad,
    hp: Biquad,
    mid_lp: Biquad,
    mid_hp: Biquad,
    /// The bin being filled: its frames so far, energy per band and peak.
    n: usize,
    sum: [f32; 3],
    peak: f32,
    out: WaveformSummary,
}

impl Summarizer {
    pub(crate) fn new(sample_rate: u32, bins_per_second: u32) -> Self {
        let sr = sample_rate as f32;
        let filter = |kind, freq| Biquad::new(BiquadCoeffs::compute(kind, sr, freq, 0.707));
        Self {
            bin_frames: (sample_rate / bins_per_second.max(1)).max(1) as usize,
            lp: filter(FilterType::LowPass, 250.0),
            hp: filter(FilterType::HighPass, 4_000.0),
            mid_lp: filter(FilterType::LowPass, 4_000.0),
            mid_hp: filter(FilterType::HighPass, 250.0),
            n: 0,
            sum: [0.0; 3],
            peak: 0.0,
            out: WaveformSummary { bins_per_second, ..WaveformSummary::default() },
        }
    }

    pub(crate) fn push(&mut self, stereo: &[f32]) {
        for [l, r] in stereo.as_chunks::<2>().0 {
            let m = 0.5 * (l + r);
            self.peak = self.peak.max(l.abs()).max(r.abs());
            let lo = self.lp.tick(0, m);
            let hi = self.hp.tick(0, m);
            let md = self.mid_hp.tick(0, self.mid_lp.tick(0, m));
            self.sum[0] += lo * lo;
            self.sum[1] += md * md;
            self.sum[2] += hi * hi;
            self.n += 1;
            if self.n == self.bin_frames {
                self.end_bin();
            }
        }
    }

    fn end_bin(&mut self) {
        let n = self.n as f32;
        let [lo, mid, hi] = self.sum;
        self.out.low.push(compress((lo / n).sqrt() * 1.6));
        self.out.mid.push(compress((mid / n).sqrt() * 1.6));
        self.out.high.push(compress((hi / n).sqrt() * 2.2));
        self.out.peak.push((self.peak.clamp(0.0, 1.0) * 255.0).round() as u8);
        (self.n, self.sum, self.peak) = (0, [0.0; 3], 0.0);
    }

    pub(crate) fn finish(mut self) -> WaveformSummary {
        if self.n > 0 {
            self.end_bin();
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bass_tone_lands_in_low_band() {
        let sr = 48_000;
        let stereo: Vec<f32> = (0..sr as usize)
            .flat_map(|i| {
                let s = (2.0 * std::f32::consts::PI * 60.0 * i as f32 / sr as f32).sin() * 0.8;
                [s, s]
            })
            .collect();
        let w = summarize(&stereo, sr, 100);
        assert_eq!(w.len(), 100);
        let b = 50;
        assert!(w.low[b] > 150, "low {}", w.low[b]);
        assert!(w.high[b] < 20, "high {}", w.high[b]);
        assert!(w.peak[b] > 190);
        let bytes = w.to_bytes();
        assert_eq!(WaveformSummary::from_bytes(&bytes), Some(w));
    }
}
