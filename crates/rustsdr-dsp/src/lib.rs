use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;

/// Frequency-domain representation of an IQ sample buffer.
#[derive(Debug, Clone)]
pub struct Spectrum {
    pub center_frequency_hz: f64,
    pub sample_rate_hz: f64,
    pub bin_width_hz: f64,
    pub magnitudes_dbfs: Vec<f32>,
}

/// Reusable FFT processor.
///
/// The FFT plan and Hann window are created once and reused for every frame.
/// The internal FFT buffer is also reused.
pub struct SpectrumProcessor {
    fft_size: usize,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    window_sum: f32,
    fft_buffer: Vec<Complex32>,
}

impl SpectrumProcessor {
    pub fn new(fft_size: usize) -> Result<Self, String> {
        if fft_size < 2 {
            return Err("FFT size must be at least 2".into());
        }

        if fft_size % 2 != 0 {
            return Err("FFT size must be even".into());
        }

        // Create the FFT plan once.
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(fft_size);

        // Precompute the Hann window once.
        let window: Vec<f32> = (0..fft_size)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (fft_size - 1) as f32).cos()))
            .collect();

        let window_sum = window.iter().sum();

        Ok(Self {
            fft_size,
            fft,
            window,
            window_sum,
            fft_buffer: vec![Complex32::new(0.0, 0.0); fft_size],
        })
    }

    pub fn fft_size(&self) -> usize {
        self.fft_size
    }

    /// Process raw RTL-SDR unsigned 8-bit interleaved IQ data.
    ///
    /// Input layout: I0, Q0, I1, Q1, ...
    pub fn process_iq_u8(
        &mut self,
        iq_bytes: &[u8],
        center_frequency_hz: f64,
        sample_rate_hz: f64,
    ) -> Result<Spectrum, String> {
        if iq_bytes.len() != self.fft_size * 2 {
            return Err(format!(
                "Expected {} IQ bytes, received {}",
                self.fft_size * 2,
                iq_bytes.len()
            ));
        }

        if sample_rate_hz <= 0.0 {
            return Err("Sample rate must be positive".into());
        }

        // Convert unsigned 8-bit IQ directly into the reusable FFT buffer.
        // Apply the precomputed Hann window during conversion.
        for (index, pair) in iq_bytes.chunks_exact(2).enumerate() {
            let i = (pair[0] as f32 - 127.5) / 127.5;
            let q = (pair[1] as f32 - 127.5) / 127.5;

            let window = self.window[index];

            self.fft_buffer[index] = Complex32::new(i * window, q * window);
        }

        self.finish_processing(center_frequency_hz, sample_rate_hz)
    }

    /// Process an existing complex IQ buffer.
    pub fn process_samples(
        &mut self,
        samples: &[Complex32],
        center_frequency_hz: f64,
        sample_rate_hz: f64,
    ) -> Result<Spectrum, String> {
        if samples.len() != self.fft_size {
            return Err(format!(
                "Expected {} complex samples, received {}",
                self.fft_size,
                samples.len()
            ));
        }

        if sample_rate_hz <= 0.0 {
            return Err("Sample rate must be positive".into());
        }

        for (index, sample) in samples.iter().enumerate() {
            self.fft_buffer[index] = *sample * self.window[index];
        }

        self.finish_processing(center_frequency_hz, sample_rate_hz)
    }

    fn finish_processing(
        &mut self,
        center_frequency_hz: f64,
        sample_rate_hz: f64,
    ) -> Result<Spectrum, String> {
        // Reuse the existing FFT buffer.
        self.fft.process(&mut self.fft_buffer);

        // FFT shift and convert magnitudes to dBFS.
        let mut magnitudes_dbfs = Vec::with_capacity(self.fft_size);

        for index in 0..self.fft_size {
            let shifted_index = (index + self.fft_size / 2) % self.fft_size;

            let magnitude = self.fft_buffer[shifted_index].norm() / self.window_sum;

            let dbfs = 20.0 * magnitude.max(1e-6).log10();

            magnitudes_dbfs.push(dbfs);
        }

        Ok(Spectrum {
            center_frequency_hz,
            sample_rate_hz,
            bin_width_hz: sample_rate_hz / self.fft_size as f64,
            magnitudes_dbfs,
        })
    }
}

/// Compatibility function for existing callers and tests.
///
/// For continuous processing, create one SpectrumProcessor and reuse it.
pub fn compute_spectrum(
    samples: &[Complex32],
    center_frequency_hz: f64,
    sample_rate_hz: f64,
) -> Result<Spectrum, String> {
    let mut processor = SpectrumProcessor::new(samples.len())?;

    processor.process_samples(samples, center_frequency_hz, sample_rate_hz)
}

impl Spectrum {
    pub fn len(&self) -> usize {
        self.magnitudes_dbfs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.magnitudes_dbfs.is_empty()
    }

    pub fn frequency_at(&self, index: usize) -> Option<f64> {
        if index >= self.len() {
            return None;
        }

        let offset = index as f64 - self.len() as f64 / 2.0;

        Some(self.center_frequency_hz + offset * self.bin_width_hz)
    }

    pub fn peak(&self) -> Option<(usize, f64, f32)> {
        let (index, magnitude) = self
            .magnitudes_dbfs
            .iter()
            .copied()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1))?;

        Some((index, self.frequency_at(index)?, magnitude))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn detects_complex_tone() {
        let n = 65_536;
        let sample_rate = 2_400_000.0;
        let center_frequency = 100_000_000.0;
        let tone_bin = 100;
        let amplitude = 0.5;

        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let phase = 2.0 * PI * tone_bin as f32 * i as f32 / n as f32;

                Complex32::new(amplitude * phase.cos(), amplitude * phase.sin())
            })
            .collect();

        let mut processor = SpectrumProcessor::new(n).unwrap();

        let spectrum = processor
            .process_samples(&samples, center_frequency, sample_rate)
            .unwrap();

        let (peak_index, _, peak_dbfs) = spectrum.peak().unwrap();

        assert_eq!(peak_index, n / 2 + tone_bin);
        assert!((peak_dbfs - (-6.02)).abs() < 0.1);
    }

    #[test]
    fn processes_raw_iq_bytes() {
        let n = 1024;
        let mut processor = SpectrumProcessor::new(n).unwrap();

        // Unsigned IQ bytes representing a constant complex signal.
        let mut iq = Vec::with_capacity(n * 2);

        for _ in 0..n {
            iq.push(255);
            iq.push(127);
        }

        let spectrum = processor
            .process_iq_u8(&iq, 100_000_000.0, 2_400_000.0)
            .unwrap();

        assert_eq!(spectrum.len(), n);
        assert!(spectrum.peak().is_some());
    }

    #[test]
    fn rejects_incorrect_iq_buffer_size() {
        let mut processor = SpectrumProcessor::new(1024).unwrap();

        let result = processor.process_iq_u8(&[0; 100], 100_000_000.0, 2_400_000.0);

        assert!(result.is_err());
    }
}
