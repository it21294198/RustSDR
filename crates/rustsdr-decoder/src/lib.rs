//! Pure-Rust starter digital decoders: Bell-202 AFSK1200 tone demodulation,
//! AX.25 frame/FCS parsing, and Mode-S ADS-B PPM frame extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ax25Frame {
    pub destination: String,
    pub source: String,
    pub path: Vec<String>,
    pub control: u8,
    pub pid: Option<u8>,
    pub information: Vec<u8>,
}
pub fn ax25_fcs(bytes: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for b in bytes {
        crc ^= *b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x8408
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
pub fn parse_ax25_frame(raw: &[u8]) -> Result<Ax25Frame, String> {
    if raw.len() < 17 {
        return Err("AX.25 frame too short".into());
    }
    let payload_len = raw.len() - 2;
    let expected = u16::from_le_bytes([raw[payload_len], raw[payload_len + 1]]);
    if ax25_fcs(&raw[..payload_len]) != expected {
        return Err("AX.25 FCS mismatch".into());
    }
    let mut addresses = Vec::new();
    let mut pos = 0;
    loop {
        if pos + 7 > payload_len {
            return Err("Truncated AX.25 address".into());
        }
        let a = &raw[pos..pos + 7];
        let call: String = a[..6]
            .iter()
            .map(|x| (*x >> 1) as char)
            .collect::<String>()
            .trim()
            .to_string();
        let ssid = (a[6] >> 1) & 0x0f;
        let full = if ssid == 0 {
            call
        } else {
            format!("{}-{}", call, ssid)
        };
        addresses.push(full);
        let last = a[6] & 1 != 0;
        pos += 7;
        if last {
            break;
        }
        if addresses.len() > 10 {
            return Err("Too many AX.25 digipeater addresses".into());
        }
    }
    if pos + 2 > payload_len {
        return Err("Missing AX.25 control/PID".into());
    }
    let control = raw[pos];
    let pid = if pos + 1 < payload_len {
        Some(raw[pos + 1])
    } else {
        None
    };
    let info_start = (pos + 2).min(payload_len);
    Ok(Ax25Frame {
        destination: addresses[0].clone(),
        source: addresses.get(1).cloned().unwrap_or_default(),
        path: addresses.into_iter().skip(2).collect(),
        control,
        pid,
        information: raw[info_start..payload_len].to_vec(),
    })
}

/// Non-coherent Bell-202 discriminator using Goertzel energy at 1200/2200 Hz.
/// Input is demodulated audio (normally 48 kHz); output is one mark/space decision per bit.
pub struct Afsk1200Demodulator {
    sample_rate: f32,
    mark_hz: f32,
    space_hz: f32,
    baud: f32,
    buffer: Vec<f32>,
    phase: f64,
}
impl Afsk1200Demodulator {
    pub fn new(sample_rate_hz: f32) -> Result<Self, String> {
        if sample_rate_hz < 8_000. || !sample_rate_hz.is_finite() {
            return Err("AFSK audio sample rate must be at least 8 kHz".into());
        }
        Ok(Self {
            sample_rate: sample_rate_hz,
            mark_hz: 1200.,
            space_hz: 2200.,
            baud: 1200.,
            buffer: Vec::new(),
            phase: 0.,
        })
    }
    pub fn process(&mut self, audio: &[f32]) -> Vec<bool> {
        self.buffer
            .extend(audio.iter().copied().filter(|x| x.is_finite()));
        let samples_per_bit = self.sample_rate / self.baud;
        let mut out = Vec::new();
        while self.buffer.len() as f32 >= samples_per_bit.floor() {
            let n = samples_per_bit.round().max(1.) as usize;
            if self.buffer.len() < n {
                break;
            }
            let window: Vec<f32> = self.buffer.drain(..n).collect();
            let mark = goertzel(&window, self.sample_rate, self.mark_hz);
            let space = goertzel(&window, self.sample_rate, self.space_hz);
            out.push(mark >= space);
            self.phase += n as f64;
        }
        out
    }
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.phase = 0.;
    }
}
fn goertzel(x: &[f32], sr: f32, f: f32) -> f64 {
    let w = 2.0 * std::f64::consts::PI * f as f64 / sr as f64;
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for v in x {
        let s = *v as f64 + coeff * s1 - s2;
        s2 = s1;
        s1 = s;
    }
    s1 * s1 + s2 * s2 - coeff * s1 * s2
}

/// NRZI decoding for AX.25: a tone transition represents zero; no transition represents one.
#[derive(Debug, Clone)]
pub struct NrziDecoder {
    previous_level: Option<bool>,
}
impl NrziDecoder {
    pub fn new() -> Self {
        Self {
            previous_level: None,
        }
    }
    pub fn reset(&mut self) {
        self.previous_level = None;
    }
    pub fn process(&mut self, tone_levels: &[bool]) -> Vec<bool> {
        let mut out = Vec::with_capacity(tone_levels.len());
        for &level in tone_levels {
            if let Some(previous) = self.previous_level {
                out.push(level == previous);
            }
            self.previous_level = Some(level);
        }
        out
    }
}
impl Default for NrziDecoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Extract HDLC frames from a continuous LSB-first bit stream. The returned bytes are
/// de-stuffed and byte-aligned; callers can pass them to `parse_ax25_frame`.
/// Extract HDLC frames from a continuous LSB-first bit stream.
/// Returned bytes are de-stuffed and byte-aligned.
/// AX.25 validation is handled separately by `parse_ax25_frame`.
pub fn extract_hdlc_frames(bits: &[bool]) -> Vec<Vec<u8>> {
    const FLAG: [bool; 8] = [false, true, true, true, true, true, true, false];

    if bits.len() < 16 {
        return Vec::new();
    }

    let mut flags = Vec::new();

    // Locate all HDLC frame delimiters.
    for i in 0..=bits.len() - 8 {
        if bits[i..i + 8] == FLAG {
            flags.push(i);
        }
    }

    let mut frames = Vec::new();

    // Extract data between consecutive flags.
    for pair in flags.windows(2) {
        let start = pair[0] + 8;
        let end = pair[1];

        if end <= start {
            continue;
        }

        if let Ok(bytes) = hdlc_unstuff(&bits[start..end]) {
            if !bytes.is_empty() {
                frames.push(bytes);
            }
        }
    }

    frames
}

/// HDLC flag and bit de-stuffing utility. Bits are supplied LSB-first after NRZI decoding.
pub fn hdlc_unstuff(bits: &[bool]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let (mut byte, mut used, mut ones) = (0u8, 0u8, 0u8);
    let mut i = 0;
    while i < bits.len() {
        let bit = bits[i];
        i += 1;
        if bit {
            ones += 1;
            if ones > 6 {
                return Err("Invalid HDLC bit run".into());
            }
        } else {
            if ones == 5 {
                ones = 0;
                continue;
            }
            ones = 0;
        }
        if bit {
            byte |= 1 << used;
        }
        used += 1;
        if used == 8 {
            out.push(byte);
            byte = 0;
            used = 0;
        }
    }
    if used != 0 {
        return Err("HDLC frame is not byte aligned".into());
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdsBMessage {
    pub bytes: Vec<u8>,
    pub downlink_format: u8,
    pub type_code: Option<u8>,
}
/// Decode one 112-bit Mode-S message from a 2 MHz envelope. Each bit is represented by
/// two samples: a pulse in the first half is 0, a pulse in the second half is 1.
pub fn decode_adsb_ppm(samples: &[f32], sample_rate_hz: f32) -> Result<AdsBMessage, String> {
    if (sample_rate_hz - 2_000_000.).abs() > 20_000. {
        return Err("ADS-B PPM decoder currently expects approximately 2 MS/s".into());
    }
    if samples.len() < 16 + 224 {
        return Err("Insufficient samples for a long ADS-B frame".into());
    }
    let mut best = None;
    let mut best_score = f32::MIN;
    for start in 0..=samples.len() - 240 {
        let p = &samples[start..start + 16];
        let score = p[0] + p[2] + p[7] + p[9] + p[14] + p[15]
            - (p[1] + p[3] + p[4] + p[5] + p[6] + p[8] + p[10] + p[11] + p[12] + p[13]);
        if score > best_score {
            best_score = score;
            best = Some(start);
        }
    }
    let start = best.ok_or("ADS-B preamble not found")?;
    let mut bytes = vec![0u8; 14];
    for bit in 0..112 {
        let a = samples[start + 16 + bit * 2];
        let b = samples[start + 17 + bit * 2];
        let one = b > a;
        if one {
            bytes[bit / 8] |= 1 << (7 - (bit % 8));
        }
    }
    let df = bytes[0] >> 3;
    if df != 17 && df != 18 {
        return Err(format!("Unsupported ADS-B downlink format {df}"));
    }
    if adsb_crc(&bytes) != 0 {
        return Err("ADS-B CRC mismatch".into());
    }
    let tc = bytes[4] >> 3;
    Ok(AdsBMessage {
        bytes,
        downlink_format: df,
        type_code: Some(tc),
    })
}
/// Mode-S CRC remainder using polynomial 0xFFF409.
pub fn adsb_crc(bytes: &[u8]) -> u32 {
    let mut crc = 0u32;
    for bit in bytes
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| (*b >> i) & 1))
    {
        let top = (crc >> 23) & 1;
        let feedback = top ^ (bit as u32);
        crc = (crc << 1) & 0x00ff_ffff;
        if feedback != 0 {
            crc ^= 0x00ff_f409;
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn afsk_rejects_invalid_sample_rate() {
        assert!(Afsk1200Demodulator::new(4000.).is_err());
        assert!(Afsk1200Demodulator::new(48000.).is_ok());
    }
    #[test]
    fn afsk_detects_mark_tone() {
        let mut d = Afsk1200Demodulator::new(48000.).unwrap();
        let audio: Vec<f32> = (0..40)
            .map(|n| (2. * std::f32::consts::PI * 1200. * n as f32 / 48000.).sin())
            .collect();
        let bits = d.process(&audio);
        assert_eq!(bits, vec![true]);
    }
    #[test]
    fn afsk_preserves_partial_bit_between_chunks() {
        let mut d = Afsk1200Demodulator::new(48000.).unwrap();
        let audio: Vec<f32> = (0..40)
            .map(|n| (2. * std::f32::consts::PI * 1200. * n as f32 / 48000.).sin())
            .collect();
        assert!(d.process(&audio[..20]).is_empty());
        assert_eq!(d.process(&audio[20..]), vec![true]);
    }
    #[test]
    fn fcs_known_empty_payload_is_deterministic() {
        assert_eq!(ax25_fcs(b"123456789"), 0x906e);
    }
    #[test]
    fn nrzi_decodes_transition_as_zero() {
        let mut d = NrziDecoder::new();
        assert_eq!(
            d.process(&[true, true, false, false, true]),
            vec![true, false, true, false]
        );
    }
    #[test]
    fn adsb_crc_matches_known_valid_frame() {
        let m = [
            0x8d, 0x40, 0x62, 0x1d, 0x58, 0xc3, 0x82, 0xd6, 0x90, 0xc8, 0xac, 0x28, 0x63, 0xa7,
        ];
        assert_eq!(adsb_crc(&m), 0);
    }

    #[test]
    fn hdlc_unstuff_removes_inserted_zero() {
        let bits = vec![true, true, true, true, true, false, false, false, false];
        let bytes = hdlc_unstuff(&bits).unwrap();
        assert_eq!(bytes, vec![0x1f]);
    }
    #[test]
    fn ax25_parser_rejects_bad_fcs() {
        assert!(parse_ax25_frame(&[0; 20]).is_err());
    }
    #[test]
    fn ax25_parser_accepts_valid_ui_frame() {
        fn addr(call: &str, last: bool) -> [u8; 7] {
            let mut a = [b' ' << 1; 7];
            for (i, c) in call.bytes().take(6).enumerate() {
                a[i] = c << 1;
            }
            a[6] = 0x60 | if last { 1 } else { 0 };
            a
        }
        let mut raw = Vec::new();
        raw.extend_from_slice(&addr("APRS", false));
        raw.extend_from_slice(&addr("N0CALL", true));
        raw.extend_from_slice(&[0x03, 0xf0]);
        raw.extend_from_slice(b"hello");
        let f = ax25_fcs(&raw);
        raw.extend_from_slice(&f.to_le_bytes());
        let parsed = parse_ax25_frame(&raw).unwrap();
        assert_eq!(parsed.destination, "APRS");
        assert_eq!(parsed.source, "N0CALL");
        assert_eq!(parsed.information, b"hello");
    }
    #[test]
    fn hdlc_extracts_between_flags() {
        let flag = [false, true, true, true, true, true, true, false];
        let mut bits = flag.to_vec();
        bits.extend([true, false, true, false, true, false, true, false]);
        bits.extend(flag);
        assert_eq!(extract_hdlc_frames(&bits), vec![vec![0x55]]);
    }
    #[test]
    fn adsb_rejects_wrong_sample_rate() {
        assert!(decode_adsb_ppm(&vec![0.; 300], 1_000_000.).is_err());
    }
    #[test]
    fn adsb_crc_returns_24_bit_value() {
        assert!(adsb_crc(&[0; 14]) <= 0x00ff_ffff);
    }
    #[test]
    fn adsb_ppm_decodes_synthetic_known_frame() {
        let msg = [
            0x8d, 0x40, 0x62, 0x1d, 0x58, 0xc3, 0x82, 0xd6, 0x90, 0xc8, 0xac, 0x28, 0x63, 0xa7,
        ];
        let mut samples = vec![0.0f32; 240];
        for i in [0usize, 2, 7, 9, 14, 15] {
            samples[i] = 1.0;
        }
        for bit in 0..112 {
            let one = (msg[bit / 8] >> (7 - bit % 8)) & 1 != 0;
            if one {
                samples[16 + bit * 2 + 1] = 1.0;
            } else {
                samples[16 + bit * 2] = 1.0;
            }
        }
        let decoded = decode_adsb_ppm(&samples, 2_000_000.).unwrap();
        assert_eq!(decoded.bytes.as_slice(), &msg);
        assert_eq!(decoded.downlink_format, 17);
    }
}
