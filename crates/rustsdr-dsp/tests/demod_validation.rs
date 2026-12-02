//! End-to-end validation using deterministic synthetic RTL-SDR U8 IQ.
//!
//! These tests intentionally exercise the public demodulator APIs. They do not
//! replace listening tests with real RF hardware, but they verify recovered
//! audio frequency, non-zero level, and stream chunk continuity.

use rustsdr_dsp::{
    AmBandwidth, AmDemodulator, AmDetectionMode, NfmBandwidth, NfmDemodulator, SsbBandwidth,
    SsbDemodulator, SsbSideband, WfmDemodulator,
};
use std::f32::consts::TAU;

const IQ_RATE: f32 = 2_400_000.0;
const AUDIO_RATE: f32 = 48_000.0;

fn encode_iq(sample: (f32, f32), output: &mut Vec<u8>) {
    // Leave headroom for the 8-bit unsigned RTL-SDR representation.
    let i = (127.5 + sample.0 * 120.0).round().clamp(0.0, 255.0) as u8;
    let q = (127.5 + sample.1 * 120.0).round().clamp(0.0, 255.0) as u8;
    output.push(i);
    output.push(q);
}

fn make_am_iq(duration_s: f32, tone_hz: f32, modulation: f32, carrier_offset_hz: f32) -> Vec<u8> {
    let count = (IQ_RATE * duration_s) as usize;
    let mut iq = Vec::with_capacity(count * 2);
    let mut carrier_phase = 0.0_f32;
    for n in 0..count {
        let t = n as f32 / IQ_RATE;
        let envelope = 0.22 * (1.0 + modulation * (TAU * tone_hz * t).cos());
        carrier_phase += TAU * carrier_offset_hz / IQ_RATE;
        encode_iq(
            (
                envelope * carrier_phase.cos(),
                envelope * carrier_phase.sin(),
            ),
            &mut iq,
        );
    }
    iq
}

fn make_fm_iq(
    duration_s: f32,
    tone_hz: f32,
    peak_deviation_hz: f32,
    carrier_offset_hz: f32,
) -> Vec<u8> {
    let count = (IQ_RATE * duration_s) as usize;
    let mut iq = Vec::with_capacity(count * 2);
    let mut phase = 0.0_f32;
    for n in 0..count {
        let t = n as f32 / IQ_RATE;
        let instantaneous_hz = carrier_offset_hz + peak_deviation_hz * (TAU * tone_hz * t).cos();
        phase += TAU * instantaneous_hz / IQ_RATE;
        encode_iq((0.65 * phase.cos(), 0.65 * phase.sin()), &mut iq);
    }
    iq
}

fn make_ssb_iq(duration_s: f32, tone_hz: f32, sideband: SsbSideband) -> Vec<u8> {
    let count = (IQ_RATE * duration_s) as usize;
    let sign = match sideband {
        SsbSideband::Usb => 1.0,
        SsbSideband::Lsb => -1.0,
    };
    let mut iq = Vec::with_capacity(count * 2);
    for n in 0..count {
        let phase = sign * TAU * tone_hz * n as f32 / IQ_RATE;
        encode_iq((0.22 * phase.cos(), 0.22 * phase.sin()), &mut iq);
    }
    iq
}

fn tone_amplitude(samples: &[f32], sample_rate_hz: f32, tone_hz: f32) -> f32 {
    // Ignore the first 50 ms to exclude FIR and PLL startup transients.
    let start = ((0.050 * sample_rate_hz) as usize).min(samples.len());
    let usable = &samples[start..];
    if usable.len() < 32 {
        return 0.0;
    }
    let mut cosine = 0.0_f64;
    let mut sine = 0.0_f64;
    for (index, sample) in usable.iter().enumerate() {
        let phase = TAU as f64 * tone_hz as f64 * index as f64 / sample_rate_hz as f64;
        cosine += *sample as f64 * phase.cos();
        sine += *sample as f64 * phase.sin();
    }
    (2.0 * (cosine * cosine + sine * sine).sqrt() / usable.len() as f64) as f32
}

fn assert_audio_is_finite_and_nonempty(audio: &[f32]) {
    assert!(!audio.is_empty(), "demodulator returned no audio");
    assert!(
        audio.iter().all(|sample| sample.is_finite()),
        "audio contains NaN/Inf"
    );
}

#[test]
fn am_envelope_recovers_known_audio_tone() {
    let iq = make_am_iq(0.30, 1_000.0, 0.45, 0.0);
    let mut demod = AmDemodulator::with_bandwidth(IQ_RATE, AmBandwidth::Khz10).unwrap();
    demod.set_agc_enabled(false);
    let audio = demod.process_iq_u8(&iq).unwrap();
    assert_audio_is_finite_and_nonempty(&audio);
    let amplitude = tone_amplitude(&audio, AUDIO_RATE, 1_000.0);
    assert!(amplitude > 0.04, "AM 1 kHz tone too weak: {amplitude}");
}

#[test]
fn am_synchronous_detector_tracks_small_carrier_offset() {
    let iq = make_am_iq(0.35, 1_000.0, 0.40, 100.0);
    let mut demod = AmDemodulator::new(IQ_RATE).unwrap();
    demod.set_detection_mode(AmDetectionMode::Synchronous);
    demod.set_agc_enabled(false);
    let audio = demod.process_iq_u8(&iq).unwrap();
    assert_audio_is_finite_and_nonempty(&audio);
    let amplitude = tone_amplitude(&audio, AUDIO_RATE, 1_000.0);
    assert!(
        amplitude > 0.025,
        "synchronous AM tone too weak: {amplitude}"
    );
}

#[test]
fn wfm_recovers_known_audio_tone_with_small_carrier_offset() {
    let iq = make_fm_iq(0.30, 1_000.0, 25_000.0, 5_000.0);
    let mut demod = WfmDemodulator::new(IQ_RATE).unwrap();
    let audio = demod.process_iq_u8(&iq).unwrap();
    assert_audio_is_finite_and_nonempty(&audio);
    let amplitude = tone_amplitude(&audio, AUDIO_RATE, 1_000.0);
    assert!(amplitude > 0.08, "WFM 1 kHz tone too weak: {amplitude}");
}

#[test]
fn nfm_12k5_recovers_known_audio_tone() {
    let iq = make_fm_iq(0.30, 1_000.0, 2_500.0, 500.0);
    let mut demod = NfmDemodulator::new(IQ_RATE, NfmBandwidth::Khz12_5).unwrap();
    let audio = demod.process_iq_u8(&iq).unwrap();
    assert_audio_is_finite_and_nonempty(&audio);
    let amplitude = tone_amplitude(&audio, AUDIO_RATE, 1_000.0);
    assert!(amplitude > 0.08, "NFM 12.5 kHz tone too weak: {amplitude}");
}

#[test]
fn nfm_25k_recovers_known_audio_tone() {
    let iq = make_fm_iq(0.30, 1_000.0, 5_000.0, 1_000.0);
    let mut demod = NfmDemodulator::new(IQ_RATE, NfmBandwidth::Khz25).unwrap();
    let audio = demod.process_iq_u8(&iq).unwrap();
    assert_audio_is_finite_and_nonempty(&audio);
    let amplitude = tone_amplitude(&audio, AUDIO_RATE, 1_000.0);
    assert!(amplitude > 0.08, "NFM 25 kHz tone too weak: {amplitude}");
}

#[test]
fn usb_recovers_positive_frequency_sideband() {
    let iq = make_ssb_iq(0.35, 1_000.0, SsbSideband::Usb);
    let mut demod =
        SsbDemodulator::with_bandwidth(IQ_RATE, SsbSideband::Usb, SsbBandwidth::Khz3_0).unwrap();
    demod.set_agc_enabled(false);
    let audio = demod.process_iq_u8(&iq).unwrap();
    assert_audio_is_finite_and_nonempty(&audio);
    let amplitude = tone_amplitude(&audio, AUDIO_RATE, 1_000.0);
    assert!(amplitude > 0.025, "USB 1 kHz tone too weak: {amplitude}");
}

#[test]
fn lsb_recovers_negative_frequency_sideband() {
    let iq = make_ssb_iq(0.35, 1_000.0, SsbSideband::Lsb);
    let mut demod =
        SsbDemodulator::with_bandwidth(IQ_RATE, SsbSideband::Lsb, SsbBandwidth::Khz3_0).unwrap();
    demod.set_agc_enabled(false);
    let audio = demod.process_iq_u8(&iq).unwrap();
    assert_audio_is_finite_and_nonempty(&audio);
    let amplitude = tone_amplitude(&audio, AUDIO_RATE, 1_000.0);
    assert!(amplitude > 0.025, "LSB 1 kHz tone too weak: {amplitude}");
}

#[test]
fn ssb_sideband_filter_rejects_the_opposite_sideband() {
    let usb_iq = make_ssb_iq(0.35, 1_000.0, SsbSideband::Usb);
    let mut lsb_demod =
        SsbDemodulator::with_bandwidth(IQ_RATE, SsbSideband::Lsb, SsbBandwidth::Khz3_0).unwrap();
    lsb_demod.set_agc_enabled(false);
    let rejected_audio = lsb_demod.process_iq_u8(&usb_iq).unwrap();
    let rejected = tone_amplitude(&rejected_audio, AUDIO_RATE, 1_000.0);

    let mut usb_demod =
        SsbDemodulator::with_bandwidth(IQ_RATE, SsbSideband::Usb, SsbBandwidth::Khz3_0).unwrap();
    usb_demod.set_agc_enabled(false);
    let passed_audio = usb_demod.process_iq_u8(&usb_iq).unwrap();
    let passed = tone_amplitude(&passed_audio, AUDIO_RATE, 1_000.0);

    assert!(passed > 0.025, "wanted USB tone too weak: {passed}");
    assert!(
        rejected < passed * 0.35,
        "opposite-sideband rejection too low: wanted={passed}, rejected={rejected}"
    );
}

#[test]
fn cw_bfo_changes_the_recovered_beat_pitch() {
    let iq = make_ssb_iq(0.35, 700.0, SsbSideband::Usb);
    let mut demod =
        SsbDemodulator::with_bandwidth(IQ_RATE, SsbSideband::Usb, SsbBandwidth::CwNarrow).unwrap();
    demod.set_agc_enabled(false);
    demod.set_bfo_frequency_hz(500.0);
    let audio = demod.process_iq_u8(&iq).unwrap();
    assert_audio_is_finite_and_nonempty(&audio);
    let beat_amplitude = tone_amplitude(&audio, AUDIO_RATE, 200.0);
    assert!(
        beat_amplitude > 0.015,
        "CW 200 Hz beat too weak: {beat_amplitude}"
    );
}

#[test]
fn am_processing_is_continuous_across_input_chunk_boundaries() {
    let iq = make_am_iq(0.12, 800.0, 0.4, 0.0);
    let mut whole = AmDemodulator::new(IQ_RATE).unwrap();
    let expected = whole.process_iq_u8(&iq).unwrap();

    let mut chunked = AmDemodulator::new(IQ_RATE).unwrap();
    let mut actual = Vec::new();
    // 8,192 bytes = 4,096 IQ pairs; deliberately not aligned to decimation 25.
    for chunk in iq.chunks(8_192) {
        actual.extend(chunked.process_iq_u8(chunk).unwrap());
    }
    assert_eq!(actual.len(), expected.len());
    let max_error = actual
        .iter()
        .zip(&expected)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_error < 1e-6,
        "chunk boundary changed AM output; max error={max_error}"
    );
}
