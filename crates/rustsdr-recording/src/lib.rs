use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAGIC: [u8; 8] = *b"RUSTSDR\0";
const FORMAT_VERSION: u16 = 1;
const MAX_METADATA_BYTES: usize = 64 * 1024;
const DEFAULT_CHUNK_BYTES: usize = 256 * 1024;

/// RTL-SDR unsigned 8-bit interleaved IQ: I0,Q0,I1,Q1,...
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IqFormat {
    U8InterleavedIq,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IqRecordingMetadata {
    pub center_frequency_hz: u64,
    pub sample_rate_hz: u32,
    pub gain_db: Option<f32>,
    pub device_name: Option<String>,
    pub started_unix_ms: u64,
    pub iq_format: IqFormat,
}

impl IqRecordingMetadata {
    pub fn new(center_frequency_hz: u64, sample_rate_hz: u32) -> Self {
        let started_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64;

        Self {
            center_frequency_hz,
            sample_rate_hz,
            gain_db: None,
            device_name: None,
            started_unix_ms,
            iq_format: IqFormat::U8InterleavedIq,
        }
    }

    fn validate(&self) -> Result<(), RecordingError> {
        if self.sample_rate_hz == 0 {
            return Err(RecordingError::InvalidMetadata(
                "sample_rate_hz must be greater than zero".into(),
            ));
        }
        if self.gain_db.is_some_and(|gain| !gain.is_finite()) {
            return Err(RecordingError::InvalidMetadata(
                "gain_db must be finite when specified".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum RecordingError {
    Io(io::Error),
    Json(serde_json::Error),
    UnsupportedVersion(u16),
    InvalidMetadata(String),
    InvalidChunkSize,
    OddIqByteCount,
    InvalidPlaybackSpeed,
}

impl fmt::Display for RecordingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "recording I/O error: {e}"),
            Self::Json(e) => write!(f, "invalid recording metadata: {e}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported .rsdr version: {v}"),
            Self::InvalidMetadata(msg) => write!(f, "invalid recording metadata: {msg}"),
            Self::InvalidChunkSize => write!(f, "IQ chunk size must be at least 2 bytes and even"),
            Self::OddIqByteCount => write!(f, "recording ended with an incomplete IQ pair"),
            Self::InvalidPlaybackSpeed => {
                write!(f, "playback speed must be finite and greater than zero")
            }
        }
    }
}

impl std::error::Error for RecordingError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Json(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for RecordingError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<serde_json::Error> for RecordingError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordingSummary {
    pub iq_pairs_written: u64,
    pub bytes_written: u64,
}

pub struct IqRecordingWriter<W: Write> {
    writer: W,
    iq_pairs_written: u64,
}

impl<W: Write> IqRecordingWriter<W> {
    pub fn new(mut writer: W, metadata: &IqRecordingMetadata) -> Result<Self, RecordingError> {
        metadata.validate()?;
        let json = serde_json::to_vec(metadata)?;
        if json.len() > MAX_METADATA_BYTES {
            return Err(RecordingError::InvalidMetadata(
                "metadata exceeds the 64 KiB format limit".into(),
            ));
        }

        writer.write_all(&MAGIC)?;
        writer.write_all(&FORMAT_VERSION.to_le_bytes())?;
        writer.write_all(&(json.len() as u32).to_le_bytes())?;
        writer.write_all(&json)?;

        Ok(Self {
            writer,
            iq_pairs_written: 0,
        })
    }

    /// Append raw unsigned 8-bit interleaved IQ bytes without conversion.
    /// Each call must contain complete I/Q pairs.
    pub fn write_iq(&mut self, bytes: &[u8]) -> Result<(), RecordingError> {
        if bytes.len() % 2 != 0 {
            return Err(RecordingError::OddIqByteCount);
        }
        self.writer.write_all(bytes)?;
        self.iq_pairs_written = self
            .iq_pairs_written
            .saturating_add((bytes.len() / 2) as u64);
        Ok(())
    }

    pub fn finish(mut self) -> Result<(W, RecordingSummary), RecordingError> {
        self.writer.flush()?;
        let summary = RecordingSummary {
            iq_pairs_written: self.iq_pairs_written,
            bytes_written: self.iq_pairs_written.saturating_mul(2),
        };
        Ok((self.writer, summary))
    }
}

impl IqRecordingWriter<BufWriter<File>> {
    pub fn create(
        path: impl AsRef<Path>,
        metadata: &IqRecordingMetadata,
    ) -> Result<Self, RecordingError> {
        Self::new(BufWriter::new(File::create(path)?), metadata)
    }
}

#[derive(Debug)]
pub struct IqRecordingReader<R: Read> {
    reader: R,
    metadata: IqRecordingMetadata,
    bytes_read: u64,
}

impl<R: Read> IqRecordingReader<R> {
    pub fn new(mut reader: R) -> Result<Self, RecordingError> {
        let mut magic = [0_u8; 8];
        reader.read_exact(&mut magic)?;
        if magic != MAGIC {
            return Err(RecordingError::InvalidMetadata(
                "file signature is not RUSTSDR".into(),
            ));
        }

        let mut version = [0_u8; 2];
        reader.read_exact(&mut version)?;
        let version = u16::from_le_bytes(version);
        if version != FORMAT_VERSION {
            return Err(RecordingError::UnsupportedVersion(version));
        }

        let mut metadata_len = [0_u8; 4];
        reader.read_exact(&mut metadata_len)?;
        let metadata_len = u32::from_le_bytes(metadata_len) as usize;
        if metadata_len == 0 || metadata_len > MAX_METADATA_BYTES {
            return Err(RecordingError::InvalidMetadata(
                "metadata length is outside the supported range".into(),
            ));
        }

        let mut json = vec![0_u8; metadata_len];
        reader.read_exact(&mut json)?;
        let metadata: IqRecordingMetadata = serde_json::from_slice(&json)?;
        metadata.validate()?;

        Ok(Self {
            reader,
            metadata,
            bytes_read: 0,
        })
    }

    pub fn metadata(&self) -> &IqRecordingMetadata {
        &self.metadata
    }

    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// Read up to `max_bytes` of raw IQ. The returned buffer always contains
    /// complete I/Q pairs. `None` means clean end-of-file.
    pub fn read_chunk(&mut self, max_bytes: usize) -> Result<Option<Vec<u8>>, RecordingError> {
        if max_bytes < 2 || max_bytes % 2 != 0 {
            return Err(RecordingError::InvalidChunkSize);
        }

        let mut bytes = vec![0_u8; max_bytes];
        let mut filled = 0;

        while filled < max_bytes {
            match self.reader.read(&mut bytes[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(RecordingError::Io(e)),
            }
        }

        if filled == 0 {
            return Ok(None);
        }

        if filled % 2 != 0 {
            let mut last = [0_u8; 1];
            match self.reader.read_exact(&mut last) {
                Ok(()) => bytes.push(last[0]),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Err(RecordingError::OddIqByteCount);
                }
                Err(e) => return Err(RecordingError::Io(e)),
            }
        }

        bytes.truncate(if filled % 2 == 0 { filled } else { filled + 1 });
        self.bytes_read = self.bytes_read.saturating_add(bytes.len() as u64);
        Ok(Some(bytes))
    }
}

impl IqRecordingReader<BufReader<File>> {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RecordingError> {
        Self::new(BufReader::new(File::open(path)?))
    }
}

/// Real-time playback wrapper. It returns the first chunk immediately, then
/// paces subsequent chunks according to sample rate and playback speed.
/// Processing time is included in the interval, preventing double-throttling.
pub struct RealtimeIqPlayback<R: Read> {
    recording: IqRecordingReader<R>,
    chunk_bytes: usize,
    speed: f64,
    next_due: Option<Instant>,
}

impl<R: Read> RealtimeIqPlayback<R> {
    pub fn new(recording: IqRecordingReader<R>) -> Self {
        Self {
            recording,
            chunk_bytes: DEFAULT_CHUNK_BYTES,
            speed: 1.0,
            next_due: None,
        }
    }

    pub fn with_chunk_bytes(mut self, chunk_bytes: usize) -> Result<Self, RecordingError> {
        if chunk_bytes < 2 || chunk_bytes % 2 != 0 {
            return Err(RecordingError::InvalidChunkSize);
        }
        self.chunk_bytes = chunk_bytes;
        Ok(self)
    }

    pub fn set_speed(&mut self, speed: f64) -> Result<(), RecordingError> {
        if !speed.is_finite() || speed <= 0.0 {
            return Err(RecordingError::InvalidPlaybackSpeed);
        }
        self.speed = speed;
        self.next_due = None;
        Ok(())
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn metadata(&self) -> &IqRecordingMetadata {
        self.recording.metadata()
    }

    pub fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, RecordingError> {
        if let Some(due) = self.next_due {
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
        }

        let chunk = self.recording.read_chunk(self.chunk_bytes)?;
        if let Some(ref bytes) = chunk {
            let iq_pairs = bytes.len() / 2;
            let seconds =
                iq_pairs as f64 / self.recording.metadata().sample_rate_hz as f64 / self.speed;
            let duration = Duration::from_secs_f64(seconds.min(60.0));
            self.next_due = Some(Instant::now() + duration);
        } else {
            self.next_due = None;
        }
        Ok(chunk)
    }
}

impl RealtimeIqPlayback<BufReader<File>> {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RecordingError> {
        Ok(Self::new(IqRecordingReader::open(path)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn metadata() -> IqRecordingMetadata {
        IqRecordingMetadata::new(100_000_000, 2_400_000)
    }

    fn encoded_recording(iq: &[u8]) -> Vec<u8> {
        let mut writer = IqRecordingWriter::new(Vec::new(), &metadata()).unwrap();
        writer.write_iq(iq).unwrap();
        writer.finish().unwrap().0
    }

    #[test]
    fn round_trip_preserves_metadata_and_raw_iq() {
        let iq = vec![127, 129, 0, 255, 64, 192, 10, 20];
        let encoded = encoded_recording(&iq);
        let mut reader = IqRecordingReader::new(Cursor::new(encoded)).unwrap();
        assert_eq!(reader.metadata().center_frequency_hz, 100_000_000);
        assert_eq!(reader.metadata().sample_rate_hz, 2_400_000);
        assert_eq!(
            reader.read_chunk(4).unwrap().unwrap(),
            vec![127, 129, 0, 255]
        );
        assert_eq!(
            reader.read_chunk(4).unwrap().unwrap(),
            vec![64, 192, 10, 20]
        );
        assert!(reader.read_chunk(4).unwrap().is_none());
        assert_eq!(reader.bytes_read(), iq.len() as u64);
    }

    #[test]
    fn writer_rejects_incomplete_iq_pair() {
        let mut writer = IqRecordingWriter::new(Vec::new(), &metadata()).unwrap();
        assert!(matches!(
            writer.write_iq(&[1, 2, 3]),
            Err(RecordingError::OddIqByteCount)
        ));
    }

    #[test]
    fn reader_rejects_invalid_signature() {
        let err = IqRecordingReader::new(Cursor::new(b"NOTRUSTSDR".to_vec())).unwrap_err();
        assert!(err.to_string().contains("signature"));
    }

    #[test]
    fn reader_rejects_unsupported_version() {
        let mut bytes = encoded_recording(&[1, 2]);
        bytes[8..10].copy_from_slice(&99_u16.to_le_bytes());
        let err = IqRecordingReader::new(Cursor::new(bytes)).unwrap_err();
        assert!(matches!(err, RecordingError::UnsupportedVersion(99)));
    }

    #[test]
    fn reader_detects_truncated_iq_pair() {
        let mut bytes = encoded_recording(&[1, 2]);
        bytes.push(3);
        let mut reader = IqRecordingReader::new(Cursor::new(bytes)).unwrap();
        assert!(matches!(
            reader.read_chunk(16),
            Err(RecordingError::OddIqByteCount)
        ));
    }

    #[test]
    fn invalid_metadata_is_rejected() {
        let mut m = metadata();
        m.sample_rate_hz = 0;
        assert!(matches!(
            IqRecordingWriter::new(Vec::new(), &m),
            Err(RecordingError::InvalidMetadata(_))
        ));
    }

    #[test]
    fn playback_speed_validation() {
        let encoded = encoded_recording(&[1, 2, 3, 4]);
        let reader = IqRecordingReader::new(Cursor::new(encoded)).unwrap();
        let mut playback = RealtimeIqPlayback::new(reader);
        assert!(playback.set_speed(2.0).is_ok());
        assert!(playback.set_speed(0.0).is_err());
        assert!(playback.set_speed(f64::NAN).is_err());
    }
}
