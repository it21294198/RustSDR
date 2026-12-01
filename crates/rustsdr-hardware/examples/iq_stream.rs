use num_complex::Complex32;
use rs_rtl::{DeviceId, RtlSdr};
use rustsdr_dsp::compute_spectrum;
use std::error::Error;
use std::time::Instant;

const CENTER_FREQUENCY: u32 = 100_000_000;
const SAMPLE_RATE: u32 = 2_400_000;
const FFT_SIZE: usize = 65_536;
const IQ_BYTES: usize = FFT_SIZE * 2;

fn main() -> Result<(), Box<dyn Error>> {
    println!("================================");
    println!("  RustSDR Live IQ + FFT Test");
    println!("================================");

    // 1. Open RTL-SDR
    let mut sdr = RtlSdr::open(DeviceId::Index(0))?;

    println!("[OK] RTL-SDR opened");
    println!("[INFO] Tuner: {:?}", sdr.tuner_type());

    // 2. Configure receiver
    sdr.set_sample_rate(SAMPLE_RATE)?;
    sdr.set_center_freq(CENTER_FREQUENCY)?;
    sdr.set_bandwidth(0)?;
    sdr.set_gain_auto()?;

    println!("[OK] Receiver configured");
    println!(
        "[INFO] Center frequency: {:.3} MHz",
        CENTER_FREQUENCY as f64 / 1_000_000.0
    );
    println!(
        "[INFO] Sample rate: {:.3} MS/s",
        SAMPLE_RATE as f64 / 1_000_000.0
    );

    // 3. Start IQ streaming
    println!("\n[STREAM] Starting IQ stream...");

    let reader = sdr.start_streaming()?;

    println!("[OK] Streaming started");
    println!("[CAPTURE] Collecting {FFT_SIZE} complex samples...");

    // 4. Capture exactly FFT_SIZE IQ pairs.
    let mut raw_iq = Vec::with_capacity(IQ_BYTES);
    let capture_start = Instant::now();

    while raw_iq.len() < IQ_BYTES {
        let Some(chunk) = reader.recv()? else {
            break;
        };

        let remaining = IQ_BYTES - raw_iq.len();
        let bytes_to_copy = chunk.len().min(remaining);

        raw_iq.extend_from_slice(&chunk[..bytes_to_copy]);
    }

    let capture_elapsed = capture_start.elapsed();

    // 5. Stop streaming.
    reader.stop();
    drop(reader);

    if raw_iq.len() != IQ_BYTES {
        return Err(format!(
            "Incomplete IQ capture: received {} of {} bytes",
            raw_iq.len(),
            IQ_BYTES
        )
        .into());
    }

    println!("[OK] Captured {} bytes", raw_iq.len());

    // 6. Convert unsigned 8-bit IQ into Complex32.
    let complex_samples: Vec<Complex32> = raw_iq
        .chunks_exact(2)
        .map(|pair| {
            let i = (pair[0] as f32 - 127.5) / 127.5;
            let q = (pair[1] as f32 - 127.5) / 127.5;

            Complex32::new(i, q)
        })
        .collect();

    println!("[OK] Converted {} complex samples", complex_samples.len());

    // 7. Calculate spectrum.
    println!("\n[FFT] Processing samples...");

    let fft_start = Instant::now();

    let spectrum = compute_spectrum(
        &complex_samples,
        CENTER_FREQUENCY as f64,
        SAMPLE_RATE as f64,
    )
    .map_err(std::io::Error::other)?;

    let fft_elapsed = fft_start.elapsed();

    // 8. Display spectrum information.
    println!("\n================================");
    println!("       FFT RESULTS");
    println!("================================");

    println!("FFT size          : {}", spectrum.len());
    println!(
        "Frequency range   : {:.6} - {:.6} MHz",
        spectrum.frequency_at(0).unwrap() / 1_000_000.0,
        spectrum.frequency_at(spectrum.len() - 1).unwrap() / 1_000_000.0
    );

    println!("Bin resolution    : {:.3} Hz", spectrum.bin_width_hz);

    println!("FFT processing    : {:?}", fft_elapsed);
    println!("Capture duration  : {:?}", capture_elapsed);

    // 9. Find strongest frequency.
    if let Some((peak_index, peak_frequency, peak_dbfs)) = spectrum.peak() {
        println!("\n--- Strongest Signal ---");

        println!("Peak bin          : {}", peak_index);
        println!(
            "Peak frequency    : {:.6} MHz",
            peak_frequency / 1_000_000.0
        );
        println!(
            "Offset from center: {:+.3} kHz",
            (peak_frequency - CENTER_FREQUENCY as f64) / 1_000.0
        );
        println!("Peak magnitude    : {:.2} dBFS", peak_dbfs);
    }

    // 10. Display spectrum samples.
    println!("\n--- First 10 Spectrum Bins ---");

    for i in 0..10.min(spectrum.len()) {
        println!(
            "Bin {:05}: {:>12.3} Hz | {:>8.2} dBFS",
            i,
            spectrum.frequency_at(i).unwrap(),
            spectrum.magnitudes_dbfs[i]
        );
    }

    println!("\n[OK] Real IQ -> FFT processing completed");

    Ok(())
}
