use num_complex::Complex32;
use rustfft::FftPlanner;
use std::f32::consts::PI;

/// Frequency-domain representation of an IQ sample buffer.
#[derive(Debug, Clone)]
pub struct Spectrum {
    pub center_frequency_hz: f64,
    pub sample_rate_hz: f64,
    pub bin_width_hz: f64,
    pub magnitudes_dbfs: Vec<f32>,
}

/// Calculate the spectrum of a complex IQ buffer.
///
/// Applies:
/// 1. Hann window
/// 2. Forward complex FFT
/// 3. FFT shift
/// 4. Magnitude normalization
/// 5. Conversion to dBFS
pub fn compute_spectrum(
    samples: &[Complex32],
    center_frequency_hz: f64,
    sample_rate_hz: f64,
) -> Result<Spectrum, String> {
    let n = samples.len();

    if n < 2 {
        return Err("At least two IQ samples are required".into());
    }

    if sample_rate_hz <= 0.0 {
        return Err("Sample rate must be positive".into());
    }

    if n % 2 != 0 {
        return Err("FFT size must be even".into());
    }

    // Create the Hann window.
    let mut buffer = Vec::with_capacity(n);
    let mut window_sum = 0.0_f32;

    for (i, sample) in samples.iter().enumerate() {
        let window = 0.5 * (1.0 - (2.0 * PI * i as f32 / (n - 1) as f32).cos());

        buffer.push(*sample * window);
        window_sum += window;
    }

    // Perform complex FFT.
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n);

    fft.process(&mut buffer);

    // FFT shift and convert magnitude to dBFS.
    let mut magnitudes_dbfs = Vec::with_capacity(n);

    for i in 0..n {
        let shifted_index = (i + n / 2) % n;
        let magnitude = buffer[shifted_index].norm() / window_sum;

        let dbfs = 20.0 * magnitude.max(1e-6).log10();

        magnitudes_dbfs.push(dbfs);
    }

    Ok(Spectrum {
        center_frequency_hz,
        sample_rate_hz,
        bin_width_hz: sample_rate_hz / n as f64,
        magnitudes_dbfs,
    })
}

impl Spectrum {
    pub fn len(&self) -> usize {
        self.magnitudes_dbfs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.magnitudes_dbfs.is_empty()
    }

    /// Frequency represented by a particular spectrum bin.
    pub fn frequency_at(&self, index: usize) -> Option<f64> {
        if index >= self.len() {
            return None;
        }

        let offset = index as f64 - self.len() as f64 / 2.0;

        Some(self.center_frequency_hz + offset * self.bin_width_hz)
    }

    /// Find the strongest frequency bin.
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

    #[test]
    fn detects_complex_tone() {
        let n = 65_536;
        let sample_rate = 2_400_000.0;
        let center_frequency = 100_000_000.0;

        // Generate a complex tone exactly 100 FFT bins above DC.
        let bin = 100;
        let amplitude = 0.5;

        let samples: Vec<Complex32> = (0..n)
            .map(|i| {
                let phase = 2.0 * PI * bin as f32 * i as f32 / n as f32;

                Complex32::new(amplitude * phase.cos(), amplitude * phase.sin())
            })
            .collect();

        let spectrum = compute_spectrum(&samples, center_frequency, sample_rate).unwrap();

        let (peak_index, peak_frequency, peak_dbfs) = spectrum.peak().unwrap();

        let expected_index = n / 2 + bin;
        let expected_frequency = center_frequency + bin as f64 * sample_rate / n as f64;

        assert_eq!(peak_index, expected_index);

        assert!((peak_frequency - expected_frequency).abs() < 0.01);

        // A complex tone with amplitude 0.5 is approximately -6.02 dBFS.
        assert!(
            (peak_dbfs - (-6.02)).abs() < 0.1,
            "Unexpected peak level: {peak_dbfs} dBFS"
        );
    }
}
