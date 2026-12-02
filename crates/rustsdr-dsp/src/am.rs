use num_complex::Complex32;
use std::f32::consts::PI;

/// Basic mono AM envelope detector for 2.4 MS/s RTL-SDR IQ.
/// Output is 48 kHz mono f32 audio. The IQ channel is filtered and
/// decimated to 96 kS/s, envelope detected, DC removed, audio filtered,
/// then decimated to 48 kS/s.
pub struct AmDemodulator {
    channel_taps: Vec<f32>,
    channel_delay: Vec<Complex32>,
    channel_pos: usize,
    input_counter: usize,
    audio_taps: Vec<f32>,
    audio_delay: Vec<f32>,
    audio_pos: usize,
    audio_counter: usize,
    dc_estimate: f32,
    dc_alpha: f32,
}

impl AmDemodulator {
    pub fn new(input_sample_rate_hz: f32) -> Result<Self, String> {
        if !input_sample_rate_hz.is_finite() || (input_sample_rate_hz - 2_400_000.0).abs() > 1.0 {
            return Err(format!(
                "AM currently expects a 2.4 MS/s receiver rate; received {:.0} samples/s",
                input_sample_rate_hz
            ));
        }
        let channel_taps = lowpass_taps(201, 38_000.0, input_sample_rate_hz);
        let audio_taps = lowpass_taps(101, 4_500.0, 96_000.0);
        Ok(Self {
            channel_delay: vec![Complex32::new(0.0, 0.0); channel_taps.len()],
            channel_taps,
            channel_pos: 0,
            input_counter: 0,
            audio_delay: vec![0.0; audio_taps.len()],
            audio_taps,
            audio_pos: 0,
            audio_counter: 0,
            dc_estimate: 0.0,
            dc_alpha: 0.0005,
        })
    }

    pub fn reset(&mut self) {
        self.channel_delay.fill(Complex32::new(0.0, 0.0));
        self.channel_pos = 0;
        self.input_counter = 0;
        self.audio_delay.fill(0.0);
        self.audio_pos = 0;
        self.audio_counter = 0;
        self.dc_estimate = 0.0;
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
            self.channel_delay[self.channel_pos] = sample;
            self.channel_pos = (self.channel_pos + 1) % self.channel_taps.len();
            let emit_96k = self.input_counter % 25 == 0;
            self.input_counter += 1;
            if !emit_96k {
                continue;
            }

            let envelope =
                fir_complex(&self.channel_delay, self.channel_pos, &self.channel_taps).norm();
            self.dc_estimate += self.dc_alpha * (envelope - self.dc_estimate);
            let baseband = (envelope - self.dc_estimate) * 4.0;
            self.audio_delay[self.audio_pos] = baseband;
            self.audio_pos = (self.audio_pos + 1) % self.audio_taps.len();

            let emit_audio = self.audio_counter % 2 == 0;
            self.audio_counter += 1;
            if !emit_audio {
                continue;
            }
            let filtered = fir_real(&self.audio_delay, self.audio_pos, &self.audio_taps);
            audio.push(filtered.clamp(-1.0, 1.0));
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
    fn constructs_for_24_msps() {
        assert!(AmDemodulator::new(2_400_000.0).is_ok());
    }
    #[test]
    fn rejects_other_sample_rates() {
        assert!(AmDemodulator::new(2_048_000.0).is_err());
    }
    #[test]
    fn outputs_finite_audio() {
        let mut demod = AmDemodulator::new(2_400_000.0).unwrap();
        let iq = vec![127_u8; 2 * 24_000];
        let audio = demod.process_iq_u8(&iq).unwrap();
        assert!(!audio.is_empty());
        assert!(audio.iter().all(|v| v.is_finite()));
    }
}
