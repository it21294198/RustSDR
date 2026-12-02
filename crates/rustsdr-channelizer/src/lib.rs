//! Multi-VFO channelizer: frequency translation, low-pass FIR filtering and decimation.
use num_complex::Complex32;
use std::f32::consts::PI;

#[derive(Debug, Clone, PartialEq)]
pub struct VfoConfig {
    pub id: u32,
    pub offset_hz: f32,
    pub bandwidth_hz: f32,
    pub decimation: usize,
}
impl VfoConfig {
    pub fn validate(&self, sample_rate_hz: f32) -> Result<(), String> {
        if !self.offset_hz.is_finite() || !self.bandwidth_hz.is_finite() || self.bandwidth_hz <= 0.0
        {
            return Err("Invalid VFO frequency or bandwidth".into());
        }
        if self.decimation == 0 {
            return Err("Decimation must be non-zero".into());
        }
        let output_rate = sample_rate_hz / self.decimation as f32;
        if self.bandwidth_hz >= output_rate * 0.9 {
            return Err("Channel bandwidth must fit inside decimated Nyquist bandwidth".into());
        }
        if self.offset_hz.abs() + self.bandwidth_hz * 0.5 >= sample_rate_hz * 0.5 {
            return Err("VFO lies outside captured instantaneous bandwidth".into());
        }
        Ok(())
    }
}
#[derive(Debug, Clone)]
pub struct VfoOutput {
    pub id: u32,
    pub sample_rate_hz: f32,
    pub samples: Vec<Complex32>,
}
impl VfoOutput {
    /// Convert normalized complex samples back to unsigned interleaved IQ for existing demodulators.
    pub fn to_iq_u8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.samples.len() * 2);
        for sample in &self.samples {
            out.push((127.5 + sample.re.clamp(-1.0, 1.0) * 127.5).round() as u8);
            out.push((127.5 + sample.im.clamp(-1.0, 1.0) * 127.5).round() as u8);
        }
        out
    }
}
struct FirDecimator {
    taps: Vec<f32>,
    delay: Vec<Complex32>,
    cursor: usize,
    decimation: usize,
    count: usize,
}
impl FirDecimator {
    fn new(cutoff_hz: f32, sample_rate_hz: f32, decimation: usize) -> Self {
        let n = 129usize;
        let fc = (cutoff_hz / sample_rate_hz).clamp(0.0001, 0.45);
        let mid = (n - 1) as f32 / 2.0;
        let mut taps = Vec::with_capacity(n);
        for i in 0..n {
            let x = i as f32 - mid;
            let sinc = if x.abs() < 1e-6 {
                2.0 * fc
            } else {
                (2.0 * PI * fc * x).sin() / (PI * x)
            };
            let win = 0.54 - 0.46 * (2.0 * PI * i as f32 / (n - 1) as f32).cos();
            taps.push(sinc * win);
        }
        let sum: f32 = taps.iter().sum();
        for t in &mut taps {
            *t /= sum;
        }
        Self {
            taps,
            delay: vec![Complex32::new(0., 0.); n],
            cursor: 0,
            decimation,
            count: 0,
        }
    }
    fn push(&mut self, x: Complex32) -> Option<Complex32> {
        self.delay[self.cursor] = x;
        self.cursor = (self.cursor + 1) % self.delay.len();
        self.count += 1;
        if self.count % self.decimation != 0 {
            return None;
        }
        let mut y = Complex32::new(0., 0.);
        let mut idx = self.cursor;
        for tap in &self.taps {
            idx = if idx == 0 {
                self.delay.len() - 1
            } else {
                idx - 1
            };
            y += self.delay[idx] * *tap;
        }
        Some(y)
    }
}
struct Channel {
    config: VfoConfig,
    phase: f32,
    phase_step: f32,
    filter: FirDecimator,
    sample_rate_hz: f32,
}
impl Channel {
    fn new(config: VfoConfig, sample_rate_hz: f32) -> Self {
        let phase_step = -2.0 * PI * config.offset_hz / sample_rate_hz;
        let filter = FirDecimator::new(
            config.bandwidth_hz * 0.55,
            sample_rate_hz,
            config.decimation,
        );
        Self {
            config,
            phase: 0.,
            phase_step,
            filter,
            sample_rate_hz,
        }
    }
    fn process(&mut self, input: &[Complex32]) -> VfoOutput {
        let mut out = Vec::with_capacity(input.len() / self.config.decimation + 1);
        for x in input {
            let osc = Complex32::from_polar(1.0, self.phase);
            self.phase = (self.phase + self.phase_step).rem_euclid(2.0 * PI);
            if let Some(y) = self.filter.push(*x * osc) {
                out.push(y);
            }
        }
        VfoOutput {
            id: self.config.id,
            sample_rate_hz: self.sample_rate_hz / self.config.decimation as f32,
            samples: out,
        }
    }
}
/// Owns independent filters and NCOs for each virtual receiver.
pub struct MultiVfoChannelizer {
    input_sample_rate_hz: f32,
    channels: Vec<Channel>,
}
impl MultiVfoChannelizer {
    pub fn new(input_sample_rate_hz: f32, configs: Vec<VfoConfig>) -> Result<Self, String> {
        if !input_sample_rate_hz.is_finite() || input_sample_rate_hz <= 0.0 {
            return Err("Input sample rate must be positive".into());
        }
        let mut ids = std::collections::HashSet::new();
        let mut channels = Vec::new();
        for c in configs {
            c.validate(input_sample_rate_hz)?;
            if !ids.insert(c.id) {
                return Err("VFO IDs must be unique".into());
            }
            channels.push(Channel::new(c, input_sample_rate_hz));
        }
        Ok(Self {
            input_sample_rate_hz,
            channels,
        })
    }
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }
    pub fn process_complex(&mut self, input: &[Complex32]) -> Vec<VfoOutput> {
        self.channels.iter_mut().map(|c| c.process(input)).collect()
    }
    pub fn process_iq_u8(&mut self, input: &[u8]) -> Vec<VfoOutput> {
        let samples: Vec<Complex32> = input
            .chunks_exact(2)
            .map(|p| Complex32::new((p[0] as f32 - 127.5) / 127.5, (p[1] as f32 - 127.5) / 127.5))
            .collect();
        self.process_complex(&samples)
    }
    pub fn input_sample_rate_hz(&self) -> f32 {
        self.input_sample_rate_hz
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_multiple_vfos_inside_captured_band() {
        let c = MultiVfoChannelizer::new(
            2_400_000.,
            vec![
                VfoConfig {
                    id: 1,
                    offset_hz: -300_000.,
                    bandwidth_hz: 25_000.,
                    decimation: 10,
                },
                VfoConfig {
                    id: 2,
                    offset_hz: 400_000.,
                    bandwidth_hz: 200_000.,
                    decimation: 4,
                },
            ],
        )
        .unwrap();
        assert_eq!(c.channel_count(), 2);
    }
    #[test]
    fn rejects_vfo_outside_instantaneous_bandwidth() {
        assert!(
            MultiVfoChannelizer::new(
                2_400_000.,
                vec![VfoConfig {
                    id: 1,
                    offset_hz: 1_300_000.,
                    bandwidth_hz: 25_000.,
                    decimation: 10
                }]
            )
            .is_err()
        );
    }
    #[test]
    fn rejects_duplicate_vfo_ids() {
        assert!(
            MultiVfoChannelizer::new(
                2_400_000.,
                vec![
                    VfoConfig {
                        id: 1,
                        offset_hz: 0.,
                        bandwidth_hz: 25_000.,
                        decimation: 10
                    },
                    VfoConfig {
                        id: 1,
                        offset_hz: 100_000.,
                        bandwidth_hz: 25_000.,
                        decimation: 10
                    }
                ]
            )
            .is_err()
        );
    }
    #[test]
    fn produces_independent_channel_outputs() {
        let mut c = MultiVfoChannelizer::new(
            2_400_000.,
            vec![
                VfoConfig {
                    id: 1,
                    offset_hz: 0.,
                    bandwidth_hz: 100_000.,
                    decimation: 4,
                },
                VfoConfig {
                    id: 2,
                    offset_hz: 200_000.,
                    bandwidth_hz: 100_000.,
                    decimation: 4,
                },
            ],
        )
        .unwrap();
        let input = vec![Complex32::new(0.2, 0.1); 4096];
        let o = c.process_complex(&input);
        assert_eq!(o.len(), 2);
        assert_eq!(o[0].id, 1);
        assert_eq!(o[1].id, 2);
        assert!(!o[0].samples.is_empty());
        assert_eq!(o[0].to_iq_u8().len(), o[0].samples.len() * 2);
    }
    #[test]
    fn iq_u8_input_is_supported() {
        let mut c = MultiVfoChannelizer::new(
            2_400_000.,
            vec![VfoConfig {
                id: 7,
                offset_hz: 0.,
                bandwidth_hz: 100_000.,
                decimation: 4,
            }],
        )
        .unwrap();
        let o = c.process_iq_u8(&vec![128; 4096]);
        assert_eq!(o[0].id, 7);
    }
}
