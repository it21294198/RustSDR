use num_complex::Complex32;
use std::f32::consts::PI;

/// Narrowband FM demodulator for 2.4 MS/s RTL-SDR IQ.
///
/// Output is mono 48 kHz f32 audio. The first channel filter/decimator
/// reduces 2.4 MS/s to 96 kS/s. A selectable 12.5/25 kHz channel filter
/// is applied at 96 kS/s, followed by an FM discriminator and audio LPF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NfmBandwidth {
    Khz12_5,
    Khz25,
}

impl NfmBandwidth {
    pub fn channel_bandwidth_hz(self) -> u32 {
        match self {
            Self::Khz12_5 => 12_500,
            Self::Khz25 => 25_000,
        }
    }

    fn cutoff_hz(self) -> f32 {
        match self {
            Self::Khz12_5 => 6_250.0,
            Self::Khz25 => 12_500.0,
        }
    }

    fn peak_deviation_hz(self) -> f32 {
        match self {
            Self::Khz12_5 => 2_500.0,
            Self::Khz25 => 5_000.0,
        }
    }
}

pub struct NfmDemodulator {
    bandwidth: NfmBandwidth,
    input_taps: Vec<f32>,
    input_delay: Vec<Complex32>,
    input_pos: usize,
    input_counter: usize,
    channel_taps: Vec<f32>,
    channel_delay: Vec<Complex32>,
    channel_pos: usize,
    previous_channel_sample: Option<Complex32>,
    audio_taps: Vec<f32>,
    audio_delay: Vec<f32>,
    audio_pos: usize,
    audio_counter: usize,
}

impl NfmDemodulator {
    pub fn new(input_sample_rate_hz: f32, bandwidth: NfmBandwidth) -> Result<Self, String> {
        if !input_sample_rate_hz.is_finite() || (input_sample_rate_hz - 2_400_000.0).abs() > 1.0 {
            return Err(format!(
                "NFM currently expects a 2.4 MS/s receiver rate; received {:.0} samples/s",
                input_sample_rate_hz
            ));
        }

        // 2.4 MS/s / 25 = 96 kS/s. This anti-alias filter keeps the
        // wanted VHF/UHF narrowband channel before decimation.
        let input_taps = lowpass_taps(201, 38_000.0, input_sample_rate_hz);
        let channel_taps = lowpass_taps(161, bandwidth.cutoff_hz(), 96_000.0);
        let audio_taps = lowpass_taps(81, 3_400.0, 96_000.0);

        Ok(Self {
            bandwidth,
            input_delay: vec![Complex32::new(0.0, 0.0); input_taps.len()],
            input_taps,
            input_pos: 0,
            input_counter: 0,
            channel_delay: vec![Complex32::new(0.0, 0.0); channel_taps.len()],
            channel_taps,
            channel_pos: 0,
            previous_channel_sample: None,
            audio_delay: vec![0.0; audio_taps.len()],
            audio_taps,
            audio_pos: 0,
            audio_counter: 0,
        })
    }

    pub fn bandwidth(&self) -> NfmBandwidth {
        self.bandwidth
    }

    pub fn reset(&mut self) {
        self.input_delay.fill(Complex32::new(0.0, 0.0));
        self.input_pos = 0;
        self.input_counter = 0;
        self.channel_delay.fill(Complex32::new(0.0, 0.0));
        self.channel_pos = 0;
        self.previous_channel_sample = None;
        self.audio_delay.fill(0.0);
        self.audio_pos = 0;
        self.audio_counter = 0;
    }

    /// Process any even-length interleaved unsigned 8-bit IQ chunk.
    pub fn process_iq_u8(&mut self, iq: &[u8]) -> Result<Vec<f32>, String> {
        if iq.len() % 2 != 0 {
            return Err("IQ byte count must be even".to_string());
        }

        let mut audio = Vec::with_capacity(iq.len() / 100 + 8);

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

            let filtered = fir_complex(&self.input_delay, self.input_pos, &self.input_taps);

            self.channel_delay[self.channel_pos] = filtered;
            self.channel_pos = (self.channel_pos + 1) % self.channel_taps.len();

            let channel = fir_complex(&self.channel_delay, self.channel_pos, &self.channel_taps);

            let Some(previous) = self.previous_channel_sample.replace(channel) else {
                continue;
            };

            let cross = previous.re * channel.im - previous.im * channel.re;
            let dot = previous.re * channel.re + previous.im * channel.im;
            let phase_delta = cross.atan2(dot);

            // At 96 kS/s, normalize the discriminator to the nominal
            // deviation associated with the selected channel bandwidth.
            let max_phase = 2.0 * PI * self.bandwidth.peak_deviation_hz() / 96_000.0;
            let demodulated = (phase_delta / max_phase).clamp(-1.5, 1.5);

            self.audio_delay[self.audio_pos] = demodulated;
            self.audio_pos = (self.audio_pos + 1) % self.audio_taps.len();

            // 96 kS/s / 2 = 48 kS/s audio.
            let emit_audio = self.audio_counter % 2 == 0;
            self.audio_counter += 1;
            if !emit_audio {
                continue;
            }

            let filtered_audio = fir_real(&self.audio_delay, self.audio_pos, &self.audio_taps);
            audio.push((filtered_audio * 0.9).clamp(-1.0, 1.0));
        }

        Ok(audio)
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
    fn constructs_both_bandwidths() {
        assert!(NfmDemodulator::new(2_400_000.0, NfmBandwidth::Khz12_5).is_ok());
        assert!(NfmDemodulator::new(2_400_000.0, NfmBandwidth::Khz25).is_ok());
    }

    #[test]
    fn rejects_unsupported_sample_rate() {
        assert!(NfmDemodulator::new(2_048_000.0, NfmBandwidth::Khz12_5).is_err());
    }

    #[test]
    fn produces_finite_audio_from_iq() {
        let mut demod = NfmDemodulator::new(2_400_000.0, NfmBandwidth::Khz12_5).unwrap();
        let iq = vec![127_u8; 2 * 24_000];
        let audio = demod.process_iq_u8(&iq).unwrap();
        assert!(!audio.is_empty());
        assert!(audio.iter().all(|sample| sample.is_finite()));
    }
}
