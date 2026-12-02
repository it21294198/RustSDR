//! Data products for constellation, IQ histogram, carrier offset, modulation hints and spectrogram.
use rustsdr_dsp::Spectrum;
use std::collections::VecDeque;
#[derive(Debug, Clone, PartialEq)]
pub struct IqView {
    pub points: Vec<[f32; 2]>,
    pub histogram_i: Vec<u32>,
    pub histogram_q: Vec<u32>,
    pub mean_i: f32,
    pub mean_q: f32,
    pub rms: f32,
    pub peak: f32,
    pub samples: usize,
}
pub fn iq_view_u8(iq: &[u8], max_points: usize, bins: usize) -> IqView {
    let bins = bins.clamp(4, 256);
    let mut hi = vec![0; bins];
    let mut hq = vec![0; bins];
    let mut points = Vec::new();
    let count = iq.len() / 2;
    let stride = (count / max_points.max(1)).max(1);
    let (mut si, mut sq, mut p, mut peak) = (0.0f64, 0.0f64, 0.0f64, 0.0f32);
    for (n, pair) in iq.chunks_exact(2).enumerate() {
        let i = (pair[0] as f32 - 127.5) / 127.5;
        let q = (pair[1] as f32 - 127.5) / 127.5;
        si += i as f64;
        sq += q as f64;
        p += (i * i + q * q) as f64;
        let m = (i * i + q * q).sqrt();
        peak = peak.max(m);
        let bi = (((i + 1.) * 0.5 * bins as f32) as usize).min(bins - 1);
        let bq = (((q + 1.) * 0.5 * bins as f32) as usize).min(bins - 1);
        hi[bi] += 1;
        hq[bq] += 1;
        if n % stride == 0 && points.len() < max_points {
            points.push([i, q]);
        }
    }
    let d = count.max(1) as f64;
    IqView {
        points,
        histogram_i: hi,
        histogram_q: hq,
        mean_i: (si / d) as f32,
        mean_q: (sq / d) as f32,
        rms: (p / d).sqrt() as f32,
        peak,
        samples: count,
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrequencyOffset {
    pub offset_hz: f64,
    pub confidence: f32,
}
/// Mean phase increment estimates residual carrier offset; confidence is reduced for noisy/low-energy input.
pub fn estimate_frequency_offset(iq: &[u8], sample_rate_hz: f64) -> Option<FrequencyOffset> {
    if iq.len() < 8 || sample_rate_hz <= 0.0 {
        return None;
    }
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    let mut energy = 0.0f64;
    let mut count = 0usize;
    for p in iq.chunks_exact(2).collect::<Vec<_>>().windows(2) {
        let a = to_complex(p[0]);
        let b = to_complex(p[1]);
        let d = b * a.conj();
        re += d.re as f64;
        im += d.im as f64;
        energy += d.norm() as f64;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let mag = (re * re + im * im).sqrt();
    let confidence = (mag / (energy + 1e-12)).clamp(0.0, 1.0) as f32;
    Some(FrequencyOffset {
        offset_hz: im.atan2(re) / (2.0 * std::f64::consts::PI) * sample_rate_hz,
        confidence,
    })
}
fn to_complex(p: &[u8]) -> ComplexPair {
    ComplexPair {
        re: (p[0] as f32 - 127.5) / 127.5,
        im: (p[1] as f32 - 127.5) / 127.5,
    }
}
#[derive(Clone, Copy)]
struct ComplexPair {
    re: f32,
    im: f32,
}
impl ComplexPair {
    fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }
    fn mul(self, b: Self) -> Self {
        Self {
            re: self.re * b.re - self.im * b.im,
            im: self.re * b.im + self.im * b.re,
        }
    }
    fn norm(self) -> f32 {
        (self.re * self.re + self.im * self.im).sqrt()
    }
}
impl std::ops::Mul for ComplexPair {
    type Output = Self;
    fn mul(self, b: Self) -> Self {
        self.mul(b)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModulationHint {
    Am,
    FmOrFsk,
    Psk,
    QamOrComplex,
    Unknown,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModulationFeatures {
    pub amplitude_cv: f32,
    pub phase_step_variance: f32,
    pub amplitude_mean: f32,
    pub phase_step_mean: f32,
}
pub fn classify_modulation(iq: &[[f32; 2]]) -> (ModulationHint, ModulationFeatures) {
    if iq.len() < 8 {
        return (
            ModulationHint::Unknown,
            ModulationFeatures {
                amplitude_cv: 0.,
                phase_step_variance: 0.,
                amplitude_mean: 0.,
                phase_step_mean: 0.,
            },
        );
    }
    let mut amps = Vec::with_capacity(iq.len());
    let mut steps = Vec::with_capacity(iq.len() - 1);
    for p in iq {
        amps.push((p[0] * p[0] + p[1] * p[1]).sqrt());
    }
    for w in iq.windows(2) {
        let a = w[0];
        let b = w[1];
        steps.push((a[0] * b[1] - a[1] * b[0]).atan2(a[0] * b[0] + a[1] * b[1]));
    }
    let mean = amps.iter().sum::<f32>() / amps.len() as f32;
    let var = amps.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / amps.len() as f32;
    let cv = var.sqrt() / (mean.abs() + 1e-6);
    let sm = steps.iter().sum::<f32>() / steps.len() as f32;
    let sv = steps.iter().map(|x| (x - sm).powi(2)).sum::<f32>() / steps.len() as f32;
    let hint = if cv > 0.35 && sv < 0.5 {
        ModulationHint::Am
    } else if cv < 0.15 && sv > 0.08 {
        ModulationHint::FmOrFsk
    } else if cv < 0.2 && sv < 0.08 {
        ModulationHint::Psk
    } else {
        ModulationHint::QamOrComplex
    };
    (
        hint,
        ModulationFeatures {
            amplitude_cv: cv,
            phase_step_variance: sv,
            amplitude_mean: mean,
            phase_step_mean: sm,
        },
    )
}
#[derive(Debug, Clone)]
pub struct Spectrogram {
    rows: VecDeque<Vec<f32>>,
    capacity: usize,
}
impl Spectrogram {
    pub fn new(capacity: usize) -> Self {
        Self {
            rows: VecDeque::with_capacity(capacity.max(1)),
            capacity: capacity.max(1),
        }
    }
    pub fn push(&mut self, s: &Spectrum) {
        if self.rows.back().is_some_and(|r| r.len() != s.len()) {
            self.rows.clear();
        }
        if self.rows.len() == self.capacity {
            self.rows.pop_front();
        }
        self.rows.push_back(s.magnitudes_dbfs.clone());
    }
    pub fn rows(&self) -> impl Iterator<Item = &[f32]> {
        self.rows.iter().map(Vec::as_slice)
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalAnalysis {
    pub peak_frequency_hz: f64,
    pub peak_dbfs: f32,
    pub noise_floor_dbfs: f32,
    pub snr_db: f32,
    pub bandwidth_occupied_hz: f64,
}
pub fn analyze_spectrum(s: &Spectrum) -> Option<SignalAnalysis> {
    if s.len() < 3 || s.bin_width_hz <= 0.0 {
        return None;
    }
    let (i, peak) = s
        .magnitudes_dbfs
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, v)| v.is_finite())
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let mut sorted: Vec<f32> = s
        .magnitudes_dbfs
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    sorted.sort_by(f32::total_cmp);
    let noise = sorted[sorted.len() / 2];
    let cutoff = peak - 20.;
    let mut l = i;
    let mut r = i;
    while l > 0 && s.magnitudes_dbfs[l - 1] >= cutoff {
        l -= 1;
    }
    while r + 1 < s.len() && s.magnitudes_dbfs[r + 1] >= cutoff {
        r += 1;
    }
    Some(SignalAnalysis {
        peak_frequency_hz: s.frequency_at(i)?,
        peak_dbfs: peak,
        noise_floor_dbfs: noise,
        snr_db: peak - noise,
        bandwidth_occupied_hz: (r - l + 1) as f64 * s.bin_width_hz,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn iq_tone(n: usize, step: f32) -> Vec<u8> {
        (0..n)
            .map(|i| {
                let a = i as f32 * step;
                ((127.5 + 100. * a.cos()).round().clamp(0., 255.)) as u8
            })
            .collect::<Vec<_>>()
            .chunks_exact(2)
            .flat_map(|x| x.to_vec())
            .collect()
    }
    #[test]
    fn iq_view_has_histograms_and_bounded_points() {
        let data = vec![128, 128, 255, 128, 0, 128, 128, 255];
        let v = iq_view_u8(&data, 2, 32);
        assert_eq!(v.points.len(), 2);
        assert_eq!(v.histogram_i.iter().sum::<u32>(), 4);
        assert_eq!(v.samples, 4);
    }
    #[test]
    fn frequency_offset_estimator_detects_tone_offset() {
        let n = 4096;
        let sr = 240_000.0_f64;
        let f = 12_000.0_f64;

        let mut iq = Vec::new();

        for k in 0..n {
            let a = 2.0 * std::f32::consts::PI * (f as f32) * (k as f32) / (sr as f32);

            iq.push((127.5 + 100.0 * a.cos()) as u8);
            iq.push((127.5 + 100.0 * a.sin()) as u8);
        }

        let e = estimate_frequency_offset(&iq, sr).unwrap();

        assert!((e.offset_hz - f).abs() < 150.0);
        assert!(e.confidence > 0.9);
    }
    #[test]
    fn spectrogram_is_bounded_and_resets_on_fft_change() {
        let mut h = Spectrogram::new(2);
        let s = Spectrum {
            center_frequency_hz: 1.,
            sample_rate_hz: 1.,
            bin_width_hz: 1.,
            magnitudes_dbfs: vec![1.; 8],
        };
        h.push(&s);
        h.push(&s);
        h.push(&s);
        assert_eq!(h.len(), 2);
        let t = Spectrum {
            magnitudes_dbfs: vec![1.; 16],
            ..s
        };
        h.push(&t);
        assert_eq!(h.len(), 1);
    }
    #[test]
    fn modulation_classifier_returns_valid_hint() {
        let points: Vec<[f32; 2]> = (0..128)
            .map(|i| {
                let a = (i as f32 * 0.3).sin();
                [a, a.cos()]
            })
            .collect();
        let (hint, features) = classify_modulation(&points);
        assert_ne!(hint, ModulationHint::Unknown);
        assert!(features.amplitude_mean > 0.);
    }
    #[test]
    fn spectrum_analysis_estimates_snr_and_bandwidth() {
        let mut v = vec![-90.; 128];
        v[63] = -40.;
        v[64] = -20.;
        v[65] = -40.;
        let s = Spectrum {
            center_frequency_hz: 100e6,
            sample_rate_hz: 128e3,
            bin_width_hz: 1e3,
            magnitudes_dbfs: v,
        };
        let a = analyze_spectrum(&s).unwrap();
        assert_eq!(a.peak_dbfs, -20.);
        assert!(a.snr_db > 0.);
        assert!(a.bandwidth_occupied_hz >= 1000.);
    }
}
