use num_complex::Complex32;
use std::f32::consts::PI;

/// Mono wideband-FM broadcast demodulator.
///
/// Input: interleaved unsigned 8-bit RTL-SDR IQ samples at 2.4 MS/s.
/// Output: mono f32 audio at 48 kHz.
///
/// Processing:
/// 1. 81-tap complex channel low-pass filter and decimate by 10 (240 kS/s).
/// 2. FM phase discriminator.
/// 3. 75 us de-emphasis.
/// 4. 65-tap audio low-pass filter and decimate by 5 (48 kS/s).
///
/// This is an initial mono WFM implementation. It does not decode stereo or RDS.
pub struct WfmDemodulator {
    input_sample_rate_hz: f32,
    channel_taps: Vec<f32>,
    channel_delay: Vec<Complex32>,
    channel_pos: usize,
    input_counter: usize,
    previous_channel_sample: Option<Complex32>,
    deemphasis: f32,
    deemphasis_alpha: f32,
    audio_taps: Vec<f32>,
    audio_delay: Vec<f32>,
    audio_pos: usize,
    audio_counter: usize,
}

impl WfmDemodulator {
    pub fn new(input_sample_rate_hz: f32) -> Result<Self, String> {
        if !input_sample_rate_hz.is_finite() || input_sample_rate_hz <= 0.0 {
            return Err("WFM input sample rate must be positive".to_string());
        }

        if (input_sample_rate_hz / 10.0 - 240_000.0).abs() > 1.0 {
            return Err(format!(
                "WFM currently expects a 2.4 MS/s receiver rate; received {:.0} samples/s",
                input_sample_rate_hz
            ));
        }

        let channel_taps = lowpass_taps(81, 100_000.0, input_sample_rate_hz);
        let audio_taps = lowpass_taps(65, 15_000.0, input_sample_rate_hz / 10.0);

        let deemphasis_tau = 75.0e-6_f32;
        let decimated_rate = input_sample_rate_hz / 10.0;
        let deemphasis_alpha = 1.0 - (-1.0 / (decimated_rate * deemphasis_tau)).exp();

        Ok(Self {
            input_sample_rate_hz,
            channel_delay: vec![Complex32::new(0.0, 0.0); channel_taps.len()],
            channel_taps,
            channel_pos: 0,
            input_counter: 0,
            previous_channel_sample: None,
            deemphasis: 0.0,
            deemphasis_alpha,
            audio_delay: vec![0.0; audio_taps.len()],
            audio_taps,
            audio_pos: 0,
            audio_counter: 0,
        })
    }

    pub fn reset(&mut self) {
        self.channel_delay.fill(Complex32::new(0.0, 0.0));
        self.channel_pos = 0;
        self.input_counter = 0;
        self.previous_channel_sample = None;
        self.deemphasis = 0.0;
        self.audio_delay.fill(0.0);
        self.audio_pos = 0;
        self.audio_counter = 0;
    }

    /// Process any even-length chunk of interleaved unsigned IQ bytes.
    pub fn process_iq_u8(&mut self, iq: &[u8]) -> Result<Vec<f32>, String> {
        if iq.len() % 2 != 0 {
            return Err("IQ byte count must be even".to_string());
        }

        let expected_audio = iq.len() / 2 / 50 + 8;
        let mut audio = Vec::with_capacity(expected_audio);

        for pair in iq.chunks_exact(2) {
            let sample = Complex32::new(
                (pair[0] as f32 - 127.5) / 127.5,
                (pair[1] as f32 - 127.5) / 127.5,
            );

            self.channel_delay[self.channel_pos] = sample;
            self.channel_pos = (self.channel_pos + 1) % self.channel_taps.len();

            let should_decimate = self.input_counter % 10 == 0;
            self.input_counter += 1;
            if !should_decimate {
                continue;
            }

            let mut filtered = Complex32::new(0.0, 0.0);
            let mut delay_index = self.channel_pos;
            for tap in &self.channel_taps {
                if delay_index == 0 {
                    delay_index = self.channel_delay.len();
                }
                delay_index -= 1;
                filtered += self.channel_delay[delay_index] * *tap;
            }

            let Some(previous) = self.previous_channel_sample.replace(filtered) else {
                continue;
            };

            let cross = previous.re * filtered.im - previous.im * filtered.re;
            let dot = previous.re * filtered.re + previous.im * filtered.im;
            let phase_delta = cross.atan2(dot);

            // A 75 kHz peak deviation at 240 kS/s corresponds to this phase step.
            let max_deviation_phase = 2.0 * PI * 75_000.0 / (self.input_sample_rate_hz / 10.0);
            let demodulated = (phase_delta / max_deviation_phase).clamp(-1.5, 1.5);

            // Broadcast FM de-emphasis (75 us, commonly used in North America
            // and parts of Asia). The audio remains mono in this first version.
            self.deemphasis += self.deemphasis_alpha * (demodulated - self.deemphasis);

            self.audio_delay[self.audio_pos] = self.deemphasis;
            self.audio_pos = (self.audio_pos + 1) % self.audio_taps.len();

            let emit_audio = self.audio_counter % 5 == 0;
            self.audio_counter += 1;
            if !emit_audio {
                continue;
            }

            let mut filtered_audio = 0.0_f32;
            let mut audio_index = self.audio_pos;
            for tap in &self.audio_taps {
                if audio_index == 0 {
                    audio_index = self.audio_delay.len();
                }
                audio_index -= 1;
                filtered_audio += self.audio_delay[audio_index] * *tap;
            }

            // Conservative output level; users can adjust system volume.
            audio.push((filtered_audio * 0.85).clamp(-1.0, 1.0));
        }

        Ok(audio)
    }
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

        // Hamming window.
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
    fn creates_wfm_demodulator_for_24_msps() {
        let demod = WfmDemodulator::new(2_400_000.0);
        assert!(demod.is_ok());
    }

    #[test]
    fn rejects_unsupported_sample_rate() {
        assert!(WfmDemodulator::new(2_048_000.0).is_err());
    }

    #[test]
    fn processes_iq_chunks_and_produces_audio() {
        let mut demod = WfmDemodulator::new(2_400_000.0).unwrap();
        let iq = vec![127_u8; 2 * 24_000];
        let audio = demod.process_iq_u8(&iq).unwrap();
        assert!(!audio.is_empty());
        assert!(audio.iter().all(|sample| sample.is_finite()));
    }
}
