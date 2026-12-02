use num_complex::Complex32;
use std::f32::consts::PI;

/// Selects the occupied AM channel width (approximately carrier ± half this value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmBandwidth {
    Khz5,
    Khz6,
    Khz8,
    Khz10,
    Khz12,
}

impl AmBandwidth {
    pub fn hz(self) -> f32 {
        match self {
            Self::Khz5 => 5_000.0,
            Self::Khz6 => 6_000.0,
            Self::Khz8 => 8_000.0,
            Self::Khz10 => 10_000.0,
            Self::Khz12 => 12_000.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Khz5 => "5 kHz",
            Self::Khz6 => "6 kHz",
            Self::Khz8 => "8 kHz",
            Self::Khz10 => "10 kHz",
            Self::Khz12 => "12 kHz",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmDetectionMode {
    Envelope,
    Synchronous,
}

/// Mono AM detector for 2.4 MS/s RTL-SDR IQ, producing 48 kHz mono audio.
///
/// The signal is anti-alias filtered and decimated to 96 kS/s, channel filtered,
/// detected, DC-blocked, audio filtered and decimated to 48 kHz.
pub struct AmDemodulator {
    prefilter_taps: Vec<f32>,
    prefilter_delay: Vec<Complex32>,
    prefilter_pos: usize,
    input_counter: usize,
    channel_taps: Vec<f32>,
    channel_delay: Vec<Complex32>,
    channel_pos: usize,
    audio_taps: Vec<f32>,
    audio_delay: Vec<f32>,
    audio_pos: usize,
    audio_counter: usize,
    dc_estimate: f32,
    dc_alpha: f32,
    bandwidth: AmBandwidth,
    detection_mode: AmDetectionMode,
    agc_enabled: bool,
    agc_power: f32,
    agc_gain: f32,
    pll_phase: f32,
    pll_frequency: f32,
}

impl AmDemodulator {
    /// Backwards-compatible constructor using a 10 kHz envelope detector.
    pub fn new(input_sample_rate_hz: f32) -> Result<Self, String> {
        Self::with_bandwidth(input_sample_rate_hz, AmBandwidth::Khz10)
    }

    pub fn with_bandwidth(
        input_sample_rate_hz: f32,
        bandwidth: AmBandwidth,
    ) -> Result<Self, String> {
        if !input_sample_rate_hz.is_finite() || (input_sample_rate_hz - 2_400_000.0).abs() > 1.0 {
            return Err(format!(
                "AM currently expects a 2.4 MS/s receiver rate; received {:.0} samples/s",
                input_sample_rate_hz
            ));
        }

        let prefilter_taps = lowpass_taps(201, 38_000.0, input_sample_rate_hz);
        let channel_taps = lowpass_taps(161, bandwidth.hz() * 0.24, 96_000.0);
        let audio_taps = lowpass_taps(101, 4_500.0, 96_000.0);

        Ok(Self {
            prefilter_delay: vec![Complex32::new(0.0, 0.0); prefilter_taps.len()],
            prefilter_taps,
            prefilter_pos: 0,
            input_counter: 0,
            channel_delay: vec![Complex32::new(0.0, 0.0); channel_taps.len()],
            channel_taps,
            channel_pos: 0,
            audio_delay: vec![0.0; audio_taps.len()],
            audio_taps,
            audio_pos: 0,
            audio_counter: 0,
            dc_estimate: 0.0,
            dc_alpha: 0.0005,
            bandwidth,
            detection_mode: AmDetectionMode::Envelope,
            agc_enabled: false,
            agc_power: 0.01,
            agc_gain: 1.0,
            pll_phase: 0.0,
            pll_frequency: 0.0,
        })
    }

    pub fn bandwidth(&self) -> AmBandwidth {
        self.bandwidth
    }

    pub fn set_bandwidth(&mut self, bandwidth: AmBandwidth) {
        if self.bandwidth != bandwidth {
            self.bandwidth = bandwidth;
            self.channel_taps = lowpass_taps(161, bandwidth.hz() * 0.24, 96_000.0);
            self.channel_delay.fill(Complex32::new(0.0, 0.0));
            self.channel_pos = 0;
        }
    }

    pub fn set_detection_mode(&mut self, mode: AmDetectionMode) {
        if self.detection_mode != mode {
            self.detection_mode = mode;
            self.pll_phase = 0.0;
            self.pll_frequency = 0.0;
            self.dc_estimate = 0.0;
        }
    }

    pub fn detection_mode(&self) -> AmDetectionMode {
        self.detection_mode
    }

    pub fn set_agc_enabled(&mut self, enabled: bool) {
        self.agc_enabled = enabled;
        if !enabled {
            self.agc_gain = 1.0;
            self.agc_power = 0.01;
        }
    }

    pub fn agc_enabled(&self) -> bool {
        self.agc_enabled
    }

    pub fn reset(&mut self) {
        self.prefilter_delay.fill(Complex32::new(0.0, 0.0));
        self.prefilter_pos = 0;
        self.input_counter = 0;
        self.channel_delay.fill(Complex32::new(0.0, 0.0));
        self.channel_pos = 0;
        self.audio_delay.fill(0.0);
        self.audio_pos = 0;
        self.audio_counter = 0;
        self.dc_estimate = 0.0;
        self.agc_power = 0.01;
        self.agc_gain = 1.0;
        self.pll_phase = 0.0;
        self.pll_frequency = 0.0;
    }

    pub fn process_iq_u8(&mut self, iq: &[u8]) -> Result<Vec<f32>, String> {
        if iq.len() % 2 != 0 {
            return Err("IQ byte count must be even".into());
        }

        let mut audio = Vec::with_capacity(iq.len() / 100 + 8);
        for pair in iq.chunks_exact(2) {
            let sample = Complex32::new(
                (pair[0] as f32 - 127.5) / 127.5,
                (pair[1] as f32 - 127.5) / 127.5,
            );

            self.prefilter_delay[self.prefilter_pos] = sample;
            self.prefilter_pos = (self.prefilter_pos + 1) % self.prefilter_taps.len();

            let emit_96k = self.input_counter % 25 == 0;
            self.input_counter += 1;
            if !emit_96k {
                continue;
            }

            let channel_sample = fir_complex(
                &self.prefilter_delay,
                self.prefilter_pos,
                &self.prefilter_taps,
            );
            self.channel_delay[self.channel_pos] = channel_sample;
            self.channel_pos = (self.channel_pos + 1) % self.channel_taps.len();

            let filtered = fir_complex(&self.channel_delay, self.channel_pos, &self.channel_taps);

            let detected = match self.detection_mode {
                AmDetectionMode::Envelope => filtered.norm(),
                AmDetectionMode::Synchronous => self.synchronous_detect(filtered),
            };

            self.dc_estimate += self.dc_alpha * (detected - self.dc_estimate);
            let baseband = (detected - self.dc_estimate) * 4.0;

            // Audio FIR runs at 96 kS/s; emit every second filtered sample.
            self.audio_delay[self.audio_pos] = baseband;
            self.audio_pos = (self.audio_pos + 1) % self.audio_taps.len();
            let emit_audio = self.audio_counter % 2 == 0;
            self.audio_counter += 1;
            if !emit_audio {
                continue;
            }

            let mut output = fir_real(&self.audio_delay, self.audio_pos, &self.audio_taps);
            if self.agc_enabled {
                output = self.apply_agc(output);
            }
            audio.push(output.clamp(-1.0, 1.0));
        }
        Ok(audio)
    }

    /// Narrow-band second-order carrier tracking loop. It follows slow carrier
    /// phase/frequency error while rejecting most AM audio sideband modulation.
    fn synchronous_detect(&mut self, input: Complex32) -> f32 {
        let (sin_phase, cos_phase) = self.pll_phase.sin_cos();
        let rotated = Complex32::new(
            input.re * cos_phase + input.im * sin_phase,
            input.im * cos_phase - input.re * sin_phase,
        );

        let phase_error = rotated.im.atan2(rotated.re);
        const PLL_ALPHA: f32 = 0.015;
        const PLL_BETA: f32 = 0.000_015;
        self.pll_frequency = (self.pll_frequency + PLL_BETA * phase_error).clamp(-0.02, 0.02);
        self.pll_phase =
            (self.pll_phase + self.pll_frequency + PLL_ALPHA * phase_error).rem_euclid(2.0 * PI);

        rotated.re
    }

    /// Smoothed RMS AGC with faster gain reduction than gain recovery.
    fn apply_agc(&mut self, sample: f32) -> f32 {
        let power = sample * sample;
        let coefficient = if power > self.agc_power { 0.02 } else { 0.001 };
        self.agc_power += coefficient * (power - self.agc_power);

        let rms = self.agc_power.sqrt().max(0.005);
        let target_gain = (0.25 / rms).clamp(0.05, 20.0);
        let gain_coefficient = if target_gain < self.agc_gain {
            0.08
        } else {
            0.003
        };
        self.agc_gain += gain_coefficient * (target_gain - self.agc_gain);
        sample * self.agc_gain
    }
}

fn fir_complex(delay: &[Complex32], next_pos: usize, taps: &[f32]) -> Complex32 {
    let mut result = Complex32::new(0.0, 0.0);
    let mut index = next_pos;
    for tap in taps {
        index = if index == 0 {
            delay.len() - 1
        } else {
            index - 1
        };
        result += delay[index] * *tap;
    }
    result
}

fn fir_real(delay: &[f32], next_pos: usize, taps: &[f32]) -> f32 {
    let mut result = 0.0;
    let mut index = next_pos;
    for tap in taps {
        index = if index == 0 {
            delay.len() - 1
        } else {
            index - 1
        };
        result += delay[index] * *tap;
    }
    result
}

fn lowpass_taps(length: usize, cutoff_hz: f32, sample_rate_hz: f32) -> Vec<f32> {
    let middle = (length - 1) as f32 / 2.0;
    let normalized_cutoff = cutoff_hz / sample_rate_hz;
    let mut taps = Vec::with_capacity(length);
    for index in 0..length {
        let offset = index as f32 - middle;
        let ideal = if offset.abs() < f32::EPSILON {
            2.0 * normalized_cutoff
        } else {
            (2.0 * normalized_cutoff * PI * offset).sin() / (PI * offset)
        };
        let window = 0.54 - 0.46 * (2.0 * PI * index as f32 / (length - 1) as f32).cos();
        taps.push(ideal * window);
    }
    let sum: f32 = taps.iter().sum();
    if sum.abs() > f32::EPSILON {
        for tap in &mut taps {
            *tap /= sum;
        }
    }
    taps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_for_24_msps() {
        assert!(AmDemodulator::new(2_400_000.0).is_ok());
    }

    #[test]
    fn rejects_other_sample_rates() {
        assert!(AmDemodulator::new(2_048_000.0).is_err());
    }

    #[test]
    fn outputs_finite_audio_in_both_detection_modes() {
        let mut demod = AmDemodulator::new(2_400_000.0).unwrap();
        let iq = vec![127_u8; 2 * 24_000];
        let audio = demod.process_iq_u8(&iq).unwrap();
        assert!(!audio.is_empty());
        assert!(audio.iter().all(|v| v.is_finite()));

        demod.set_detection_mode(AmDetectionMode::Synchronous);
        demod.reset();
        let audio = demod.process_iq_u8(&iq).unwrap();
        assert!(!audio.is_empty());
        assert!(audio.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn bandwidth_change_rebuilds_channel_filter() {
        let mut demod = AmDemodulator::new(2_400_000.0).unwrap();
        demod.set_bandwidth(AmBandwidth::Khz6);
        assert_eq!(demod.bandwidth(), AmBandwidth::Khz6);
    }

    #[test]
    fn agc_keeps_audio_finite() {
        let mut demod = AmDemodulator::new(2_400_000.0).unwrap();
        demod.set_agc_enabled(true);
        let iq = vec![180_u8; 2 * 48_000];
        let audio = demod.process_iq_u8(&iq).unwrap();
        assert!(audio.iter().all(|v| v.is_finite()));
        assert!(audio.iter().all(|v| (-1.0..=1.0).contains(v)));
    }
}
