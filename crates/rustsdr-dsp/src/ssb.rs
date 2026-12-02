use num_complex::Complex32;
use std::f32::consts::PI;

/// Sideband selected by the SSB product detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsbSideband {
    Usb,
    Lsb,
}

/// Selectable SSB voice passband width. The lower edge remains fixed at 250 Hz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsbBandwidth {
    Khz1_8,
    Khz2_4,
    Khz3_0,
}

impl SsbBandwidth {
    pub fn high_cut_hz(self) -> f32 {
        match self {
            Self::Khz1_8 => 1_800.0,
            Self::Khz2_4 => 2_400.0,
            Self::Khz3_0 => 3_000.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Khz1_8 => "1.8 kHz",
            Self::Khz2_4 => "2.4 kHz",
            Self::Khz3_0 => "3.0 kHz",
        }
    }
}

/// Mono single-sideband demodulator for RTL-SDR IQ.
///
/// Input: interleaved unsigned 8-bit IQ at 2.4 MS/s.
/// Output: mono f32 audio at 48 kHz.
///
/// The signal is anti-alias filtered and decimated to 96 kS/s. A complex
/// band-pass filter selects the requested 250-3000 Hz sideband. A complex
/// oscillator then applies the BFO offset before conversion to real audio.
pub struct SsbDemodulator {
    sideband: SsbSideband,
    bandwidth: SsbBandwidth,
    bfo_frequency_hz: f32,
    bfo_phase: f32,

    input_taps: Vec<f32>,
    input_delay: Vec<Complex32>,
    input_pos: usize,
    input_counter: usize,

    sideband_taps: Vec<Complex32>,
    sideband_delay: Vec<Complex32>,
    sideband_pos: usize,

    audio_taps: Vec<f32>,
    audio_delay: Vec<f32>,
    audio_pos: usize,
    audio_counter: usize,
}

impl SsbDemodulator {
    pub fn new(input_sample_rate_hz: f32, sideband: SsbSideband) -> Result<Self, String> {
        Self::with_bandwidth(input_sample_rate_hz, sideband, SsbBandwidth::Khz3_0)
    }

    pub fn with_bandwidth(
        input_sample_rate_hz: f32,
        sideband: SsbSideband,
        bandwidth: SsbBandwidth,
    ) -> Result<Self, String> {
        if !input_sample_rate_hz.is_finite() || (input_sample_rate_hz - 2_400_000.0).abs() > 1.0 {
            return Err(format!(
                "SSB currently expects a 2.4 MS/s receiver rate; received {:.0} samples/s",
                input_sample_rate_hz
            ));
        }

        // 2.4 MS/s / 25 = 96 kS/s.
        let input_taps = lowpass_taps(201, 38_000.0, input_sample_rate_hz);

        // Select the configured voice band on the requested side of zero IF.
        let sideband_taps =
            sideband_bandpass_taps(401, 250.0, bandwidth.high_cut_hz(), 96_000.0, sideband);

        // Allow for the selected audio band shifted by the full +/-3 kHz BFO.
        let audio_taps = lowpass_taps(101, 7_000.0, 96_000.0);

        Ok(Self {
            sideband,
            bandwidth,
            bfo_frequency_hz: 0.0,
            bfo_phase: 0.0,
            input_delay: vec![Complex32::new(0.0, 0.0); input_taps.len()],
            input_taps,
            input_pos: 0,
            input_counter: 0,
            sideband_delay: vec![Complex32::new(0.0, 0.0); sideband_taps.len()],
            sideband_taps,
            sideband_pos: 0,
            audio_delay: vec![0.0; audio_taps.len()],
            audio_taps,
            audio_pos: 0,
            audio_counter: 0,
        })
    }

    pub fn sideband(&self) -> SsbSideband {
        self.sideband
    }

    pub fn bandwidth(&self) -> SsbBandwidth {
        self.bandwidth
    }

    /// Set the audio-frequency offset applied by the product detector.
    ///
    /// Positive values lower the recovered audio pitch for either sideband;
    /// negative values raise it. The phase accumulator is preserved for continuity.
    pub fn set_bfo_frequency_hz(&mut self, frequency_hz: f32) {
        self.bfo_frequency_hz = if frequency_hz.is_finite() {
            frequency_hz.clamp(-3_000.0, 3_000.0)
        } else {
            0.0
        };
    }

    pub fn bfo_frequency_hz(&self) -> f32 {
        self.bfo_frequency_hz
    }

    pub fn reset(&mut self) {
        self.input_delay.fill(Complex32::new(0.0, 0.0));
        self.input_pos = 0;
        self.input_counter = 0;

        self.sideband_delay.fill(Complex32::new(0.0, 0.0));
        self.sideband_pos = 0;

        self.audio_delay.fill(0.0);
        self.audio_pos = 0;
        self.audio_counter = 0;
        self.bfo_phase = 0.0;
    }

    /// Process any even-length chunk of interleaved unsigned 8-bit IQ.
    pub fn process_iq_u8(&mut self, iq: &[u8]) -> Result<Vec<f32>, String> {
        if iq.len() % 2 != 0 {
            return Err("IQ byte count must be even".to_string());
        }

        let mut audio = Vec::with_capacity(iq.len() / 50 + 8);
        let bfo_direction = match self.sideband {
            SsbSideband::Usb => -1.0_f32,
            SsbSideband::Lsb => 1.0_f32,
        };
        let bfo_step = bfo_direction * 2.0 * PI * self.bfo_frequency_hz / 96_000.0;

        for pair in iq.chunks_exact(2) {
            let sample = Complex32::new(
                (pair[0] as f32 - 127.5) / 127.5,
                (pair[1] as f32 - 127.5) / 127.5,
            );

            self.input_delay[self.input_pos] = sample;
            self.input_pos = (self.input_pos + 1) % self.input_taps.len();

            let emit_96k = self.input_counter % 25 == 0;
            self.input_counter += 1;
            if !emit_96k {
                continue;
            }

            let channel =
                fir_complex_real_taps(&self.input_delay, self.input_pos, &self.input_taps);

            self.sideband_delay[self.sideband_pos] = channel;
            self.sideband_pos = (self.sideband_pos + 1) % self.sideband_taps.len();

            let selected = fir_complex_complex_taps(
                &self.sideband_delay,
                self.sideband_pos,
                &self.sideband_taps,
            );

            // Apply a continuous complex BFO. The direction is reversed for
            // LSB so a positive BFO has the same intuitive pitch direction.
            let oscillator = Complex32::new(self.bfo_phase.cos(), self.bfo_phase.sin());
            let shifted = selected * oscillator;
            self.bfo_phase = (self.bfo_phase + bfo_step).rem_euclid(2.0 * PI);

            // The selected analytic sideband is converted to real audio.
            let detected_audio = shifted.re * 2.0;

            self.audio_delay[self.audio_pos] = detected_audio;
            self.audio_pos = (self.audio_pos + 1) % self.audio_taps.len();

            // 96 kS/s / 2 = 48 kS/s.
            let emit_audio = self.audio_counter % 2 == 0;
            self.audio_counter += 1;
            if !emit_audio {
                continue;
            }

            let filtered_audio = fir_real(&self.audio_delay, self.audio_pos, &self.audio_taps);
            audio.push((filtered_audio * 0.8).clamp(-1.0, 1.0));
        }

        Ok(audio)
    }
}

fn fir_complex_real_taps(delay: &[Complex32], next_pos: usize, taps: &[f32]) -> Complex32 {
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

fn fir_complex_complex_taps(delay: &[Complex32], next_pos: usize, taps: &[Complex32]) -> Complex32 {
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

    normalize_real_taps(&mut taps);
    taps
}

fn sideband_bandpass_taps(
    length: usize,
    low_hz: f32,
    high_hz: f32,
    sample_rate_hz: f32,
    sideband: SsbSideband,
) -> Vec<Complex32> {
    let center_hz = (low_hz + high_hz) * 0.5;
    let half_width_hz = (high_hz - low_hz) * 0.5;
    let lowpass = lowpass_taps(length, half_width_hz, sample_rate_hz);
    let sign = match sideband {
        SsbSideband::Usb => 1.0,
        SsbSideband::Lsb => -1.0,
    };

    lowpass
        .into_iter()
        .enumerate()
        .map(|(index, tap)| {
            let offset = index as f32 - (length - 1) as f32 / 2.0;
            let phase = sign * 2.0 * PI * center_hz * offset / sample_rate_hz;
            Complex32::new(tap * phase.cos(), tap * phase.sin())
        })
        .collect()
}

fn normalize_real_taps(taps: &mut [f32]) {
    let sum: f32 = taps.iter().sum();
    if sum.abs() > f32::EPSILON {
        for tap in taps {
            *tap /= sum;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_usb_and_lsb_demodulators() {
        assert!(SsbDemodulator::new(2_400_000.0, SsbSideband::Usb).is_ok());
        assert!(SsbDemodulator::new(2_400_000.0, SsbSideband::Lsb).is_ok());
    }

    #[test]
    fn supports_each_bandwidth() {
        for bandwidth in [
            SsbBandwidth::Khz1_8,
            SsbBandwidth::Khz2_4,
            SsbBandwidth::Khz3_0,
        ] {
            let demod =
                SsbDemodulator::with_bandwidth(2_400_000.0, SsbSideband::Usb, bandwidth).unwrap();
            assert_eq!(demod.bandwidth(), bandwidth);
        }
        assert_eq!(SsbBandwidth::Khz1_8.high_cut_hz(), 1_800.0);
        assert_eq!(SsbBandwidth::Khz2_4.high_cut_hz(), 2_400.0);
        assert_eq!(SsbBandwidth::Khz3_0.high_cut_hz(), 3_000.0);
    }

    #[test]
    fn rejects_unsupported_sample_rate() {
        assert!(SsbDemodulator::new(2_048_000.0, SsbSideband::Usb).is_err());
    }

    #[test]
    fn bfo_is_clamped_to_supported_range() {
        let mut demod = SsbDemodulator::new(2_400_000.0, SsbSideband::Usb).unwrap();
        demod.set_bfo_frequency_hz(4_000.0);
        assert_eq!(demod.bfo_frequency_hz(), 3_000.0);
        demod.set_bfo_frequency_hz(-4_000.0);
        assert_eq!(demod.bfo_frequency_hz(), -3_000.0);
    }

    #[test]
    fn non_finite_bfo_resets_to_zero() {
        let mut demod = SsbDemodulator::new(2_400_000.0, SsbSideband::Lsb).unwrap();
        demod.set_bfo_frequency_hz(f32::NAN);
        assert_eq!(demod.bfo_frequency_hz(), 0.0);
    }

    #[test]
    fn produces_finite_audio_from_iq_chunks() {
        for sideband in [SsbSideband::Usb, SsbSideband::Lsb] {
            let mut demod = SsbDemodulator::new(2_400_000.0, sideband).unwrap();
            let iq = vec![127_u8; 2 * 24_000];
            let audio = demod.process_iq_u8(&iq).unwrap();
            assert!(!audio.is_empty());
            assert!(audio.iter().all(|sample| sample.is_finite()));
        }
    }

    #[test]
    fn bfo_processing_remains_finite() {
        for sideband in [SsbSideband::Usb, SsbSideband::Lsb] {
            let mut demod = SsbDemodulator::new(2_400_000.0, sideband).unwrap();
            demod.set_bfo_frequency_hz(750.0);
            let iq = vec![127_u8; 2 * 48_000];
            let audio = demod.process_iq_u8(&iq).unwrap();
            assert!(audio.iter().all(|sample| sample.is_finite()));
        }
    }

    #[test]
    fn rejects_odd_iq_buffer() {
        let mut demod = SsbDemodulator::new(2_400_000.0, SsbSideband::Usb).unwrap();
        assert!(demod.process_iq_u8(&[127, 128, 127]).is_err());
    }
}
