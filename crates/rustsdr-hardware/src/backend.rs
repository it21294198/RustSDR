use rs_rtl::{AsyncReadHandle, DeviceId, RtlSdr};

use rustsdr_core::{ReceiverConfig, SdrDeviceInfo};

/// Common interface for an active IQ stream.
pub trait IqStream: Send {
    /// Read the next chunk of interleaved unsigned 8-bit IQ samples.
    fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, String>;

    /// Request the stream to stop.
    fn stop(&mut self);
}

/// Common interface for SDR hardware backends.
pub trait SdrBackend: Send + Sync {
    fn name(&self) -> &'static str;

    fn discover_devices(&self) -> Result<Vec<SdrDeviceInfo>, String>;

    fn open_stream(
        &self,
        device_index: usize,
        config: ReceiverConfig,
    ) -> Result<Box<dyn IqStream>, String>;
}

/// Current RTL-SDR backend using rs-rtl.
#[derive(Debug, Default, Clone, Copy)]
pub struct RsRtlBackend;

/// Active RTL-SDR stream.
///
/// The reader is declared before the device so it is dropped first.
/// This ensures the streaming session is stopped before the device
/// handle is released.
struct RsRtlIqStream {
    reader: AsyncReadHandle,
    _device: RtlSdr,
}

impl IqStream for RsRtlIqStream {
    fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.reader
            .recv()
            .map_err(|error| format!("RTL-SDR streaming error: {error}"))
    }

    fn stop(&mut self) {
        self.reader.stop();
    }
}

impl Drop for RsRtlIqStream {
    fn drop(&mut self) {
        self.reader.stop();
    }
}

impl SdrBackend for RsRtlBackend {
    fn name(&self) -> &'static str {
        "rs-rtl"
    }

    fn discover_devices(&self) -> Result<Vec<SdrDeviceInfo>, String> {
        crate::discover_rtl_devices()
    }

    fn open_stream(
        &self,
        device_index: usize,
        config: ReceiverConfig,
    ) -> Result<Box<dyn IqStream>, String> {
        // Open the selected device.
        let mut sdr = RtlSdr::open(DeviceId::Index(device_index))
            .map_err(|error| format!("Failed to open RTL-SDR: {error}"))?;

        // Configure sample rate.
        sdr.set_sample_rate(config.sample_rate.0)
            .map_err(|error| format!("Sample rate configuration failed: {error}"))?;

        // Configure center frequency.
        let frequency = u32::try_from(config.center_frequency.0)
            .map_err(|_| "Center frequency is too large".to_string())?;

        sdr.set_center_freq(frequency)
            .map_err(|error| format!("Frequency configuration failed: {error}"))?;

        // Automatic IF bandwidth.
        sdr.set_bandwidth(0)
            .map_err(|error| format!("Bandwidth configuration failed: {error}"))?;

        // Configure gain.
        match config.gain_db {
            Some(gain) => {
                let gain_tenth_db = (gain * 10.0).round() as i32;

                sdr.set_gain_manual(gain_tenth_db)
                    .map_err(|error| format!("Manual gain configuration failed: {error}"))?;
            }

            None => {
                sdr.set_gain_auto()
                    .map_err(|error| format!("Automatic gain configuration failed: {error}"))?;
            }
        }

        // Start streaming.
        let reader = sdr
            .start_streaming()
            .map_err(|error| format!("Failed to start IQ streaming: {error}"))?;

        println!("[HARDWARE] {} opened device {}", self.name(), device_index);

        Ok(Box::new(RsRtlIqStream {
            reader,
            _device: sdr,
        }))
    }
}
