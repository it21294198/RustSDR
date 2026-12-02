//! Wideband spectrum scanner, signal tracking, squelch, activity log and CSV export.
use rustsdr_dsp::Spectrum;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

pub const MIN_SCAN_HZ: u64 = 25_000_000;
pub const MAX_SCAN_HZ: u64 = 1_760_000_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScannerConfig {
    pub start_hz: u64,
    pub end_hz: u64,
    pub sample_rate_hz: u32,
    pub coverage_fraction: f32,
    pub threshold_dbfs: f32,
    pub release_db: f32,
    pub hold_ms: u64,
    pub merge_tolerance_hz: f64,
    pub min_prominence_db: f32,
}
impl ScannerConfig {
    pub fn validate(self) -> Result<Self, String> {
        if self.start_hz < MIN_SCAN_HZ || self.end_hz > MAX_SCAN_HZ || self.start_hz > self.end_hz {
            return Err("Scan range must be within 25–1760 MHz".into());
        }
        if self.sample_rate_hz == 0 {
            return Err("Sample rate must be non-zero".into());
        }
        if !(0.25..=1.0).contains(&self.coverage_fraction) {
            return Err("Coverage fraction must be 0.25–1.0".into());
        }
        if !self.threshold_dbfs.is_finite() || !(-160.0..=0.0).contains(&self.threshold_dbfs) {
            return Err("Threshold must be -160..0 dBFS".into());
        }
        if !self.release_db.is_finite() || !(0.0..=60.0).contains(&self.release_db) {
            return Err("Release hysteresis must be 0..60 dB".into());
        }
        if self.hold_ms == 0
            || !self.merge_tolerance_hz.is_finite()
            || self.merge_tolerance_hz < 0.0
        {
            return Err("Invalid hold or merge tolerance".into());
        }
        Ok(self)
    }
    pub fn centers(&self) -> Vec<u64> {
        let half = self.sample_rate_hz as f64 * 0.5;
        let stride = (self.sample_rate_hz as f64 * self.coverage_fraction as f64).max(1.0);
        let mut centers = Vec::new();
        let mut center = self.start_hz as f64 + half;
        if center > self.end_hz as f64 {
            center = (self.start_hz as f64 + self.end_hz as f64) * 0.5;
        }
        loop {
            let c = center.round() as u64;
            if centers.last().copied() != Some(c) {
                centers.push(c);
            }
            if center + half >= self.end_hz as f64 {
                break;
            }
            center += stride;
        }
        centers
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SignalRecord {
    pub frequency_hz: f64,
    pub peak_dbfs: f32,
    pub noise_floor_dbfs: f32,
    pub snr_db: f32,
    pub bandwidth_occupied_hz: f64,
    pub first_seen_unix_ms: u128,
    pub last_seen_unix_ms: u128,
    pub detections: u64,
    pub active: bool,
    pub held: bool,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Peak {
    pub frequency_hz: f64,
    pub level_dbfs: f32,
    pub bandwidth_hz: f64,
    pub noise_floor_dbfs: f32,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectionConfig {
    pub threshold_dbfs: f32,
    pub min_prominence_db: f32,
    pub min_spacing_hz: f64,
    pub max_peaks: usize,
}
impl Default for DetectionConfig {
    fn default() -> Self {
        Self {
            threshold_dbfs: -65.0,
            min_prominence_db: 6.0,
            min_spacing_hz: 12_500.0,
            max_peaks: 64,
        }
    }
}

/// Finds all local maxima above threshold, not only the strongest spectrum bin.
pub fn detect_spectrum_peaks(s: &Spectrum, cfg: DetectionConfig) -> Vec<Peak> {
    let v = &s.magnitudes_dbfs;
    if v.len() < 3 || !s.bin_width_hz.is_finite() || s.bin_width_hz <= 0.0 {
        return Vec::new();
    }
    let mut noise_values: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if noise_values.is_empty() {
        return Vec::new();
    }
    noise_values.sort_by(f32::total_cmp);
    let noise = noise_values[noise_values.len() / 2];
    let mut peaks = Vec::new();
    for i in 1..v.len() - 1 {
        if !v[i].is_finite() || v[i] < cfg.threshold_dbfs || v[i] < v[i - 1] || v[i] <= v[i + 1] {
            continue;
        }
        if v[i] - v[i - 1].min(v[i + 1]) < cfg.min_prominence_db {
            continue;
        }
        let mut left = i;
        let mut right = i;
        let edge = v[i] - 3.0;
        while left > 0 && v[left - 1].is_finite() && v[left - 1] >= edge {
            left -= 1;
        }
        while right + 1 < v.len() && v[right + 1].is_finite() && v[right + 1] >= edge {
            right += 1;
        }
        if let Some(freq) = s.frequency_at(i) {
            peaks.push(Peak {
                frequency_hz: parabolic_frequency(v, i, s).unwrap_or(freq),
                level_dbfs: v[i],
                bandwidth_hz: (right - left + 1) as f64 * s.bin_width_hz,
                noise_floor_dbfs: noise,
            });
        }
    }
    peaks.sort_by(|a, b| b.level_dbfs.total_cmp(&a.level_dbfs));
    let mut selected: Vec<Peak> = Vec::new();
    for p in peaks {
        if selected
            .iter()
            .all(|q| (q.frequency_hz - p.frequency_hz).abs() >= cfg.min_spacing_hz)
        {
            selected.push(p);
            if selected.len() >= cfg.max_peaks.max(1) {
                break;
            }
        }
    }
    selected.sort_by(|a, b| a.frequency_hz.total_cmp(&b.frequency_hz));
    selected
}
fn parabolic_frequency(v: &[f32], i: usize, s: &Spectrum) -> Option<f64> {
    if i == 0 || i + 1 >= v.len() {
        return None;
    }
    let a = v[i - 1] as f64;
    let b = v[i] as f64;
    let c = v[i + 1] as f64;
    let den = a - 2.0 * b + c;
    if !den.is_finite() || den.abs() < 1e-12 {
        return None;
    }
    let delta = (0.5 * (a - c) / den).clamp(-0.5, 0.5);
    Some(s.frequency_at(i)? + delta * s.bin_width_hz)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScannerState {
    Stopped,
    Scanning,
    HoldingSignal,
    Paused,
}
#[derive(Debug, Clone)]
pub struct WidebandScanner {
    config: ScannerConfig,
    centers: Vec<u64>,
    index: usize,
    state: ScannerState,
    records: BTreeMap<i64, SignalRecord>,
    session_started_ms: u128,
    last_activity_ms: u128,
}
impl WidebandScanner {
    pub fn new(config: ScannerConfig) -> Result<Self, String> {
        let config = config.validate()?;
        let centers = config.centers();
        if centers.is_empty() {
            return Err("No scan centers generated".into());
        }
        Ok(Self {
            config,
            centers,
            index: 0,
            state: ScannerState::Stopped,
            records: BTreeMap::new(),
            session_started_ms: 0,
            last_activity_ms: 0,
        })
    }
    pub fn start(&mut self, now_ms: u128) -> u64 {
        self.index = 0;
        self.records.clear();
        self.session_started_ms = now_ms;
        self.last_activity_ms = now_ms;
        self.state = ScannerState::Scanning;
        self.centers[0]
    }
    pub fn stop(&mut self) {
        self.state = ScannerState::Stopped;
    }
    pub fn pause(&mut self) {
        if self.state != ScannerState::Stopped {
            self.state = ScannerState::Paused;
        }
    }
    pub fn resume(&mut self) {
        if self.state == ScannerState::Paused {
            self.state = ScannerState::Scanning;
        }
    }
    pub fn state(&self) -> ScannerState {
        self.state
    }
    pub fn current_center_hz(&self) -> Option<u64> {
        self.centers.get(self.index).copied()
    }
    pub fn centers(&self) -> &[u64] {
        &self.centers
    }
    pub fn records(&self) -> Vec<SignalRecord> {
        self.records.values().cloned().collect()
    }
    /// Process each FFT frame. Active signals hold the current scan region until hold_ms
    /// expires; release hysteresis prevents threshold chatter. Repeated peaks update one row.
    pub fn observe(&mut self, s: &Spectrum, now_ms: u128) -> Vec<SignalRecord> {
        if self.state != ScannerState::Scanning && self.state != ScannerState::HoldingSignal {
            return Vec::new();
        }
        let cfg = DetectionConfig {
            threshold_dbfs: self.config.threshold_dbfs,
            min_prominence_db: self.config.min_prominence_db,
            min_spacing_hz: (s.bin_width_hz * 2.0).max(1.0),
            max_peaks: 128,
        };
        let peaks = detect_spectrum_peaks(s, cfg);
        let mut updates = Vec::new();
        for p in peaks {
            let key = (p.frequency_hz / self.config.merge_tolerance_hz.max(s.bin_width_hz)).round()
                as i64;
            let rec = self.records.entry(key).or_insert(SignalRecord {
                frequency_hz: p.frequency_hz,
                peak_dbfs: p.level_dbfs,
                noise_floor_dbfs: p.noise_floor_dbfs,
                snr_db: p.level_dbfs - p.noise_floor_dbfs,
                bandwidth_occupied_hz: p.bandwidth_hz,
                first_seen_unix_ms: now_ms,
                last_seen_unix_ms: now_ms,
                detections: 0,
                active: true,
                held: true,
            });
            rec.frequency_hz = 0.8 * rec.frequency_hz + 0.2 * p.frequency_hz;
            rec.peak_dbfs = rec.peak_dbfs.max(p.level_dbfs);
            rec.noise_floor_dbfs = p.noise_floor_dbfs;
            rec.snr_db = rec.peak_dbfs - rec.noise_floor_dbfs;
            rec.bandwidth_occupied_hz = rec.bandwidth_occupied_hz.max(p.bandwidth_hz);
            rec.last_seen_unix_ms = now_ms;
            rec.detections += 1;
            rec.active = true;
            rec.held = true;
            updates.push(rec.clone());
        }
        if !updates.is_empty() {
            self.last_activity_ms = now_ms;
            self.state = ScannerState::HoldingSignal;
        }
        let release_level = self.config.threshold_dbfs - self.config.release_db;
        for rec in self.records.values_mut() {
            if now_ms.saturating_sub(rec.last_seen_unix_ms) > u128::from(self.config.hold_ms) {
                rec.held = false;
                rec.active = false;
            } else if rec.active && rec.peak_dbfs < release_level {
                rec.active = false;
            }
        }
        if self.state == ScannerState::HoldingSignal
            && now_ms.saturating_sub(self.last_activity_ms) >= u128::from(self.config.hold_ms)
        {
            self.state = ScannerState::Scanning;
        }
        updates
    }
    /// Called after the current center's dwell interval. The host retunes to returned center.
    pub fn advance(&mut self) -> Option<u64> {
        if self.state == ScannerState::Stopped
            || self.state == ScannerState::Paused
            || self.state == ScannerState::HoldingSignal
        {
            return None;
        }
        self.index += 1;
        if self.index >= self.centers.len() {
            self.state = ScannerState::Stopped;
            return None;
        }
        self.centers.get(self.index).copied()
    }
    pub fn export_csv(&self, path: &std::path::Path) -> Result<(), String> {
        let mut out = String::from(
            "frequency_hz,peak_dbfs,noise_floor_dbfs,snr_db,occupied_bandwidth_hz,first_seen_unix_ms,last_seen_unix_ms,detections,active,held\n",
        );
        for r in self.records.values() {
            out.push_str(&format!(
                "{:.3},{:.2},{:.2},{:.2},{:.1},{},{},{},{},{}\n",
                r.frequency_hz,
                r.peak_dbfs,
                r.noise_floor_dbfs,
                r.snr_db,
                r.bandwidth_occupied_hz,
                r.first_seen_unix_ms,
                r.last_seen_unix_ms,
                r.detections,
                r.active,
                r.held
            ));
        }
        std::fs::write(path, out).map_err(|e| format!("Write scan CSV: {e}"))
    }
    pub fn save_session_json(&self, path: &std::path::Path) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(&self.records()).map_err(|e| e.to_string())?;
        std::fs::write(path, data).map_err(|e| e.to_string())
    }
}
pub fn unix_time_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cfg() -> ScannerConfig {
        ScannerConfig {
            start_hz: 100_000_000,
            end_hz: 106_000_000,
            sample_rate_hz: 2_400_000,
            coverage_fraction: 0.8,
            threshold_dbfs: -50.,
            release_db: 8.,
            hold_ms: 1000,
            merge_tolerance_hz: 10_000.,
            min_prominence_db: 5.,
        }
    }
    fn spectrum(center: f64, peaks: &[(usize, f32)]) -> Spectrum {
        let mut v = vec![-90.; 1024];
        for (i, x) in peaks {
            v[*i] = *x;
            if *i > 0 {
                v[*i - 1] = -70.;
            }
            if *i + 1 < v.len() {
                v[*i + 1] = -70.;
            }
        }
        Spectrum {
            center_frequency_hz: center,
            sample_rate_hz: 2_400_000.,
            bin_width_hz: 2_400_000. / 1024.,
            magnitudes_dbfs: v,
        }
    }
    #[test]
    fn coverage_centers_overlap_and_cover_range() {
        let c = cfg();
        let centers = c.centers();
        assert!(centers.len() >= 3);
        assert!(centers[0] as f64 - 1_200_000. <= c.start_hz as f64 + 1_000_000.);
        assert!(centers.last().unwrap() + 1_200_000 >= c.end_hz);
    }
    #[test]
    fn detects_multiple_peaks_in_one_fft() {
        let s = spectrum(101_200_000., &[(200, -30.), (600, -25.), (850, -40.)]);
        let p = detect_spectrum_peaks(
            &s,
            DetectionConfig {
                threshold_dbfs: -50.,
                min_prominence_db: 5.,
                min_spacing_hz: 1000.,
                max_peaks: 32,
            },
        );
        assert_eq!(p.len(), 3);
    }
    #[test]
    fn repeated_detection_merges_into_same_activity_row() {
        let mut x = WidebandScanner::new(cfg()).unwrap();
        x.start(1);
        let s = spectrum(101_200_000., &[(200, -30.)]);
        x.observe(&s, 10);
        x.observe(&s, 20);
        assert_eq!(x.records().len(), 1);
        assert_eq!(x.records()[0].detections, 2);
    }
    #[test]
    fn signal_hold_prevents_advance_until_expiry() {
        let mut x = WidebandScanner::new(cfg()).unwrap();
        x.start(1);
        let s = spectrum(101_200_000., &[(200, -30.)]);
        x.observe(&s, 10);
        assert_eq!(x.state(), ScannerState::HoldingSignal);
        assert_eq!(x.advance(), None);
        x.observe(&spectrum(101_200_000., &[]), 2_000);
        assert_eq!(x.state(), ScannerState::Scanning);
        assert!(x.advance().is_some());
    }
    #[test]
    fn pause_and_resume_work() {
        let mut x = WidebandScanner::new(cfg()).unwrap();
        x.start(1);
        x.pause();
        assert_eq!(x.advance(), None);
        x.resume();
        assert!(x.advance().is_some());
    }
    #[test]
    fn squelch_threshold_rejects_weak_signal() {
        let s = spectrum(100_000_000., &[(200, -60.)]);
        let p = detect_spectrum_peaks(
            &s,
            DetectionConfig {
                threshold_dbfs: -50.,
                ..DetectionConfig::default()
            },
        );
        assert!(p.is_empty());
    }
    #[test]
    fn csv_export_writes_header_and_activity() {
        let mut x = WidebandScanner::new(cfg()).unwrap();
        x.start(1);
        x.observe(&spectrum(101_200_000., &[(200, -30.)]), 10);
        let p = std::env::temp_dir().join(format!("scan-{}.csv", std::process::id()));
        x.export_csv(&p).unwrap();
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(t.contains("frequency_hz"));
        assert!(t.lines().count() >= 2);
        let _ = std::fs::remove_file(p);
    }
}
