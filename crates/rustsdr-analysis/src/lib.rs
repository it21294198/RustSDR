//! Hardware-independent frequency management, spectrum scanning and IQ analysis.
use rustsdr_dsp::Spectrum;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const MIN_FREQUENCY_HZ: u64 = 25_000_000;
pub const MAX_FREQUENCY_HZ: u64 = 1_760_000_000;
pub const SUPPORTED_FFT_SIZES: [usize; 7] = [1024, 2048, 4096, 8192, 16384, 32768, 65536];
pub fn is_supported_fft_size(size: usize) -> bool {
    SUPPORTED_FFT_SIZES.contains(&size)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrequencyBookmark {
    pub name: String,
    pub frequency_hz: u64,
    pub mode: String,
}
impl FrequencyBookmark {
    pub fn new(name: impl Into<String>, frequency_hz: u64) -> Result<Self, String> {
        let name = name.into().trim().to_string();
        if name.is_empty() {
            return Err("Bookmark name cannot be empty".into());
        }
        if !(MIN_FREQUENCY_HZ..=MAX_FREQUENCY_HZ).contains(&frequency_hz) {
            return Err("Bookmark frequency is outside 25–1760 MHz".into());
        }
        Ok(Self {
            name,
            frequency_hz,
            mode: "WFM".into(),
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BandPreset {
    pub name: &'static str,
    pub start_hz: u64,
    pub end_hz: u64,
    pub tune_hz: u64,
    pub description: &'static str,
}
pub const BAND_PRESETS: &[BandPreset] = &[
    BandPreset {
        name: "FM Broadcast",
        start_hz: 88_000_000,
        end_hz: 108_000_000,
        tune_hz: 99_500_000,
        description: "Broadcast FM",
    },
    BandPreset {
        name: "Airband",
        start_hz: 118_000_000,
        end_hz: 137_000_000,
        tune_hz: 127_500_000,
        description: "Civil aviation AM",
    },
    BandPreset {
        name: "2 m Amateur",
        start_hz: 144_000_000,
        end_hz: 148_000_000,
        tune_hz: 145_500_000,
        description: "Amateur VHF",
    },
    BandPreset {
        name: "Marine VHF",
        start_hz: 156_000_000,
        end_hz: 162_000_000,
        tune_hz: 156_800_000,
        description: "Marine VHF",
    },
    BandPreset {
        name: "70 cm Amateur",
        start_hz: 420_000_000,
        end_hz: 450_000_000,
        tune_hz: 433_500_000,
        description: "Amateur UHF",
    },
    BandPreset {
        name: "433 MHz ISM",
        start_hz: 433_050_000,
        end_hz: 434_790_000,
        tune_hz: 433_920_000,
        description: "Short-range devices; regional rules apply",
    },
    BandPreset {
        name: "868 MHz SRD",
        start_hz: 863_000_000,
        end_hz: 870_000_000,
        tune_hz: 868_000_000,
        description: "Short-range devices; check local allocation",
    },
    BandPreset {
        name: "915 MHz ISM",
        start_hz: 902_000_000,
        end_hz: 928_000_000,
        tune_hz: 915_000_000,
        description: "ISM allocation varies by region",
    },
    BandPreset {
        name: "GPS L1",
        start_hz: 1_575_420_000,
        end_hz: 1_575_420_000,
        tune_hz: 1_575_420_000,
        description: "GNSS L1 receive/analysis only",
    },
];
pub fn load_bookmarks(path: &std::path::Path) -> Result<Vec<FrequencyBookmark>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Read bookmarks: {e}"))?;
    let values: Vec<FrequencyBookmark> =
        serde_json::from_slice(&bytes).map_err(|e| format!("Parse bookmarks: {e}"))?;
    Ok(values
        .into_iter()
        .filter(|b| {
            !b.name.trim().is_empty()
                && (MIN_FREQUENCY_HZ..=MAX_FREQUENCY_HZ).contains(&b.frequency_hz)
        })
        .collect())
}
pub fn save_bookmarks(
    path: &std::path::Path,
    bookmarks: &[FrequencyBookmark],
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Create bookmark directory: {e}"))?;
    }
    let bytes =
        serde_json::to_vec_pretty(bookmarks).map_err(|e| format!("Serialize bookmarks: {e}"))?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, bytes).map_err(|e| format!("Write bookmarks: {e}"))?;
    std::fs::rename(&temp, path).map_err(|e| format!("Commit bookmarks: {e}"))?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakDetectionConfig {
    pub threshold_dbfs: f32,
    pub min_prominence_db: f32,
    pub min_spacing_hz: f64,
    pub max_peaks: usize,
}
impl Default for PeakDetectionConfig {
    fn default() -> Self {
        Self {
            threshold_dbfs: -70.0,
            min_prominence_db: 6.0,
            min_spacing_hz: 12_500.0,
            max_peaks: 32,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalPeak {
    pub frequency_hz: f64,
    pub level_dbfs: f32,
    pub bin_index: usize,
}
pub fn detect_peaks(s: &Spectrum, c: PeakDetectionConfig) -> Vec<SignalPeak> {
    let v = &s.magnitudes_dbfs;
    if v.len() < 3 || !s.bin_width_hz.is_finite() || s.bin_width_hz <= 0.0 {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    for i in 1..v.len() - 1 {
        let level = v[i];
        if level.is_finite()
            && level >= c.threshold_dbfs
            && level >= v[i - 1]
            && level > v[i + 1]
            && level - v[i - 1].min(v[i + 1]) >= c.min_prominence_db
        {
            if let Some(f) = s.frequency_at(i) {
                candidates.push(SignalPeak {
                    frequency_hz: f,
                    level_dbfs: level,
                    bin_index: i,
                });
            }
        }
    }
    candidates.sort_by(|a, b| b.level_dbfs.total_cmp(&a.level_dbfs));
    let mut selected: Vec<SignalPeak> = Vec::new();
    for p in candidates {
        if selected
            .iter()
            .all(|q| (q.frequency_hz - p.frequency_hz).abs() >= c.min_spacing_hz)
        {
            selected.push(p);
            if selected.len() >= c.max_peaks.max(1) {
                break;
            }
        }
    }
    selected.sort_by(|a, b| a.frequency_hz.total_cmp(&b.frequency_hz));
    selected
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrumMetrics {
    pub peak_frequency_hz: f64,
    pub peak_level_dbfs: f32,
    pub noise_floor_dbfs: f32,
    pub peak_to_noise_db: f32,
    pub occupied_bandwidth_20db_hz: f64,
}
pub fn spectrum_metrics(s: &Spectrum) -> Option<SpectrumMetrics> {
    if s.is_empty() || s.bin_width_hz <= 0.0 {
        return None;
    }
    let (pi, peak) = s
        .magnitudes_dbfs
        .iter()
        .copied()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let mut sorted: Vec<f32> = s
        .magnitudes_dbfs
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f32::total_cmp);
    let noise = sorted[sorted.len() / 2];
    let cutoff = peak - 20.0;
    let mut first = pi;
    let mut last = pi;
    while first > 0 && s.magnitudes_dbfs[first - 1] >= cutoff {
        first -= 1;
    }
    while last + 1 < s.len() && s.magnitudes_dbfs[last + 1] >= cutoff {
        last += 1;
    }
    Some(SpectrumMetrics {
        peak_frequency_hz: s.frequency_at(pi)?,
        peak_level_dbfs: peak,
        noise_floor_dbfs: noise,
        peak_to_noise_db: peak - noise,
        occupied_bandwidth_20db_hz: (last - first + 1) as f64 * s.bin_width_hz,
    })
}
/// Exponential moving average of spectrum magnitudes; 1 means no averaging.
pub struct SpectrumAverager {
    averages: usize,
    previous: Option<Spectrum>,
}
impl SpectrumAverager {
    pub fn new(n: usize) -> Self {
        Self {
            averages: n.clamp(1, 256),
            previous: None,
        }
    }
    pub fn set_averages(&mut self, n: usize) {
        let n = n.clamp(1, 256);
        if n != self.averages {
            self.averages = n;
            self.previous = None;
        }
    }
    pub fn reset(&mut self) {
        self.previous = None;
    }
    pub fn process(&mut self, current: &Spectrum) -> Spectrum {
        if self.averages == 1 {
            self.previous = Some(current.clone());
            return current.clone();
        }
        let Some(prev) = &self.previous else {
            self.previous = Some(current.clone());
            return current.clone();
        };
        if prev.len() != current.len()
            || prev.center_frequency_hz != current.center_frequency_hz
            || prev.sample_rate_hz != current.sample_rate_hz
        {
            self.previous = Some(current.clone());
            return current.clone();
        }
        // Average linear power, then convert back to dBFS. Averaging logarithmic
        // dB values directly would bias the result.
        let alpha = 2.0 / (self.averages as f32 + 1.0);
        let mut out = current.clone();
        for (v, p) in out.magnitudes_dbfs.iter_mut().zip(&prev.magnitudes_dbfs) {
            let old_power = 10.0_f32.powf(*p / 10.0);
            let new_power = 10.0_f32.powf(*v / 10.0);
            let averaged = old_power + alpha * (new_power - old_power);
            *v = 10.0 * averaged.max(1e-16).log10();
        }
        self.previous = Some(out.clone());
        out
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct IqAnalysis {
    pub points: Vec<[f32; 2]>,
    pub dc_i: f32,
    pub dc_q: f32,
    pub rms_magnitude: f32,
    pub peak_magnitude: f32,
    pub sample_count: usize,
}
pub fn analyze_iq_u8(iq: &[u8], max_points: usize) -> IqAnalysis {
    let count = iq.len() / 2;
    let (mut si, mut sq, mut power) = (0.0_f64, 0.0_f64, 0.0_f64);
    let mut peak = 0.0_f32;
    let stride = (count / max_points.max(1)).max(1);
    let mut points = Vec::with_capacity(max_points.min(count));
    for (n, p) in iq.chunks_exact(2).enumerate() {
        let i = (p[0] as f32 - 127.5) / 127.5;
        let q = (p[1] as f32 - 127.5) / 127.5;
        let m = (i * i + q * q).sqrt();
        si += i as f64;
        sq += q as f64;
        power += (i * i + q * q) as f64;
        peak = peak.max(m);
        if n % stride == 0 && points.len() < max_points {
            points.push([i, q]);
        }
    }
    let d = count.max(1) as f64;
    IqAnalysis {
        points,
        dc_i: (si / d) as f32,
        dc_q: (sq / d) as f32,
        rms_magnitude: (power / d).sqrt() as f32,
        peak_magnitude: peak,
        sample_count: count,
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScanConfig {
    pub start_hz: u64,
    pub end_hz: u64,
    pub step_hz: u64,
    pub dwell_ms: u32,
    pub threshold_dbfs: f32,
}
impl ScanConfig {
    pub fn validate(self) -> Result<Self, String> {
        if self.start_hz < MIN_FREQUENCY_HZ
            || self.end_hz > MAX_FREQUENCY_HZ
            || self.start_hz > self.end_hz
        {
            return Err(
                "Scan range must be within 25–1760 MHz and start must not exceed end".into(),
            );
        }
        if self.step_hz == 0 || !(50..=60_000).contains(&self.dwell_ms) {
            return Err("Scan step must be positive and dwell must be 50–60000 ms".into());
        }
        if !self.threshold_dbfs.is_finite() || !(-160.0..=0.0).contains(&self.threshold_dbfs) {
            return Err("Scan threshold must be between -160 and 0 dBFS".into());
        }
        Ok(self)
    }
}
pub struct FrequencyScanner {
    config: ScanConfig,
    current_hz: u64,
    elapsed: Duration,
    active: bool,
    reported_this_dwell: bool,
}
impl FrequencyScanner {
    pub fn new(config: ScanConfig) -> Result<Self, String> {
        let config = config.validate()?;
        Ok(Self {
            current_hz: config.start_hz,
            config,
            elapsed: Duration::ZERO,
            active: false,
            reported_this_dwell: false,
        })
    }
    pub fn start(&mut self) -> u64 {
        self.current_hz = self.config.start_hz;
        self.elapsed = Duration::ZERO;
        self.active = true;
        self.reported_this_dwell = false;
        self.current_hz
    }
    pub fn stop(&mut self) {
        self.active = false;
    }
    pub fn is_active(&self) -> bool {
        self.active
    }
    pub fn current_frequency_hz(&self) -> u64 {
        self.current_hz
    }
    pub fn observe(&mut self, s: &Spectrum) -> Vec<SignalPeak> {
        if !self.active || self.reported_this_dwell {
            return Vec::new();
        }
        let peaks = detect_peaks(
            s,
            PeakDetectionConfig {
                threshold_dbfs: self.config.threshold_dbfs,
                min_prominence_db: 5.0,
                min_spacing_hz: 12_500.0,
                max_peaks: 8,
            },
        );
        if !peaks.is_empty() {
            self.reported_this_dwell = true;
        }
        peaks
    }
    pub fn advance(&mut self, elapsed: Duration) -> Option<u64> {
        if !self.active {
            return None;
        }
        self.elapsed += elapsed;
        if self.elapsed < Duration::from_millis(self.config.dwell_ms as u64) {
            return None;
        }
        self.elapsed = Duration::ZERO;
        self.reported_this_dwell = false;
        let next = self.current_hz.saturating_add(self.config.step_hz);
        if next > self.config.end_hz {
            self.active = false;
            return None;
        }
        self.current_hz = next;
        Some(next)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn spec(v: Vec<f32>) -> Spectrum {
        Spectrum {
            center_frequency_hz: 100_000_000.0,
            sample_rate_hz: 1_000_000.0,
            bin_width_hz: 1_000.0,
            magnitudes_dbfs: v,
        }
    }
    #[test]
    fn fft_size_set_is_valid() {
        assert!(
            SUPPORTED_FFT_SIZES
                .iter()
                .all(|n| is_supported_fft_size(*n) && n % 2 == 0)
        );
        assert!(!is_supported_fft_size(1000));
    }
    #[test]
    fn bookmark_validation() {
        assert!(FrequencyBookmark::new(" ", 100_000_000).is_err());
        assert!(FrequencyBookmark::new("bad", 1).is_err());
        assert_eq!(
            FrequencyBookmark::new("FM", 99_500_000)
                .unwrap()
                .frequency_hz,
            99_500_000
        );
    }
    #[test]
    fn presets_within_tuner_range() {
        assert!(BAND_PRESETS.iter().all(|p| p.start_hz >= MIN_FREQUENCY_HZ
            && p.end_hz <= MAX_FREQUENCY_HZ
            && p.start_hz <= p.end_hz));
    }
    #[test]
    fn bookmark_persistence_round_trip() {
        let p = std::env::temp_dir().join(format!("rustsdr-bookmarks-{}.json", std::process::id()));
        let b = vec![FrequencyBookmark::new("test", 100_000_000).unwrap()];
        let _ = std::fs::remove_file(&p);
        save_bookmarks(&p, &b).unwrap();
        assert_eq!(load_bookmarks(&p).unwrap(), b);
        let _ = std::fs::remove_file(p);
    }
    #[test]
    fn peak_detector_finds_local_peak() {
        let p = detect_peaks(
            &spec(vec![-90., -80., -60., -30., -65., -82.]),
            PeakDetectionConfig {
                threshold_dbfs: -50.,
                min_prominence_db: 6.,
                min_spacing_hz: 0.,
                max_peaks: 10,
            },
        );
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].bin_index, 3);
    }
    #[test]
    fn peak_detector_respects_threshold_and_spacing() {
        let s = spec(vec![-90., -30., -80., -32., -90.]);
        let p = detect_peaks(
            &s,
            PeakDetectionConfig {
                threshold_dbfs: -50.,
                min_prominence_db: 3.,
                min_spacing_hz: 3_000.,
                max_peaks: 10,
            },
        );
        assert_eq!(p.len(), 1);
        assert!(
            detect_peaks(
                &s,
                PeakDetectionConfig {
                    threshold_dbfs: -20.,
                    ..Default::default()
                }
            )
            .is_empty()
        );
    }
    #[test]
    fn peak_detector_rejects_flat_spectrum() {
        assert!(detect_peaks(&spec(vec![-40.; 16]), Default::default()).is_empty());
    }
    #[test]
    fn spectrum_average_blends_and_resets() {
        let mut a = SpectrumAverager::new(3);
        let x = spec(vec![-60., -50., -40.]);
        a.process(&x);
        let y = spec(vec![-30., -20., -10.]);
        let z = a.process(&y);
        assert!(z.magnitudes_dbfs[0] > -60.0 && z.magnitudes_dbfs[0] < -30.0);
        let mut tuned = y.clone();
        tuned.center_frequency_hz += 1e6;
        assert_eq!(a.process(&tuned).magnitudes_dbfs, tuned.magnitudes_dbfs);
    }
    #[test]
    fn averaging_uses_linear_power_domain() {
        let mut a = SpectrumAverager::new(3);
        let first = spec(vec![-60.]);
        let second = spec(vec![-30.]);
        a.process(&first);
        let out = a.process(&second);
        assert!((out.magnitudes_dbfs[0] - (-33.01)).abs() < 0.2);
    }
    #[test]
    fn one_frame_average_is_unmodified() {
        let mut a = SpectrumAverager::new(1);
        let s = spec(vec![-33., -22.]);
        assert_eq!(a.process(&s).magnitudes_dbfs, s.magnitudes_dbfs);
    }
    #[test]
    fn iq_analysis_returns_bounded_points() {
        let mut iq = Vec::new();
        for n in 0..1000 {
            iq.extend_from_slice(&[128 + (n % 20) as u8, 128]);
        }
        let a = analyze_iq_u8(&iq, 100);
        assert_eq!(a.sample_count, 1000);
        assert!(a.points.len() <= 100);
        assert!(a.rms_magnitude >= 0.);
    }
    #[test]
    fn metrics_reject_non_finite_spectrum() {
        let mut s = spec(vec![f32::NAN, f32::INFINITY]);
        assert!(spectrum_metrics(&s).is_none());
        s.magnitudes_dbfs.clear();
        assert!(spectrum_metrics(&s).is_none());
    }
    #[test]
    fn scanner_validates_config() {
        assert!(
            ScanConfig {
                start_hz: 1,
                end_hz: 100,
                step_hz: 1,
                dwell_ms: 100,
                threshold_dbfs: -50.
            }
            .validate()
            .is_err()
        );
        assert!(
            ScanConfig {
                start_hz: 100_000_000,
                end_hz: 101_000_000,
                step_hz: 0,
                dwell_ms: 100,
                threshold_dbfs: -50.
            }
            .validate()
            .is_err()
        );
    }
    #[test]
    fn scanner_advances_and_stops_at_end() {
        let c = ScanConfig {
            start_hz: 100_000_000,
            end_hz: 100_300_000,
            step_hz: 100_000,
            dwell_ms: 100,
            threshold_dbfs: -60.,
        };
        let mut s = FrequencyScanner::new(c).unwrap();
        assert_eq!(s.start(), 100_000_000);
        assert_eq!(s.advance(Duration::from_millis(50)), None);
        assert_eq!(s.advance(Duration::from_millis(50)), Some(100_100_000));
        assert_eq!(s.advance(Duration::from_millis(100)), Some(100_200_000));
        assert_eq!(s.advance(Duration::from_millis(100)), Some(100_300_000));
        assert_eq!(s.advance(Duration::from_millis(100)), None);
        assert!(!s.is_active());
    }
    #[test]
    fn scanner_reports_once_per_dwell() {
        let c = ScanConfig {
            start_hz: 100_000_000,
            end_hz: 100_100_000,
            step_hz: 100_000,
            dwell_ms: 100,
            threshold_dbfs: -50.,
        };
        let mut s = FrequencyScanner::new(c).unwrap();
        s.start();
        let v = spec(vec![-90., -80., -25., -80., -90.]);
        assert_eq!(s.observe(&v).len(), 1);
        assert!(s.observe(&v).is_empty());
    }
    #[test]
    fn spectrum_metrics_estimate_peak_and_noise() {
        let m = spectrum_metrics(&spec(vec![-80., -60., -30., -60., -80.])).unwrap();
        assert_eq!(m.peak_level_dbfs, -30.);
        assert_eq!(m.peak_frequency_hz, 99_999_500.);
        assert!(m.occupied_bandwidth_20db_hz >= 1_000.);
    }
}
