use rs_rtl::{AsyncReadControlHandle, AsyncReadHandle, DeviceId, RtlSdr};

use rustsdr_core::{ReceiverConfig, SdrDeviceInfo};

/// A running IQ stream exposed by a concrete SDR backend.
pub trait IqStream: Send {
    fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, String>;
    fn tune(&mut self, frequency_hz: u64) -> Result<(), String>;
    fn stop(&mut self);
}

/// Hardware abstraction used by the GUI and DSP pipeline.
pub trait SdrBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn discover_devices(&self) -> Result<Vec<SdrDeviceInfo>, String>;
    fn open_stream(
        &self,
        device_index: usize,
        config: ReceiverConfig,
    ) -> Result<Box<dyn IqStream>, String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RsRtlBackend;

struct RsRtlIqStream {
    reader: AsyncReadHandle,
    control: AsyncReadControlHandle,
    _device: RtlSdr,
}

impl IqStream for RsRtlIqStream {
    fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.reader
            .recv()
            .map_err(|error| format!("RTL-SDR streaming error: {error}"))
    }

    fn tune(&mut self, frequency_hz: u64) -> Result<(), String> {
        let frequency = u32::try_from(frequency_hz)
            .map_err(|_| "Requested frequency exceeds the RTL-SDR frequency range".to_string())?;

        self.control
            .tune(frequency)
            .map_err(|error| format!("RTL-SDR tuning failed: {error}"))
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
        let mut sdr = RtlSdr::open(DeviceId::Index(device_index))
            .map_err(|error| format!("Failed to open RTL-SDR: {error}"))?;

        sdr.set_sample_rate(config.sample_rate.0)
            .map_err(|error| format!("Sample rate configuration failed: {error}"))?;

        let frequency = u32::try_from(config.center_frequency.0)
            .map_err(|_| "Center frequency is too large".to_string())?;

        sdr.set_center_freq(frequency)
            .map_err(|error| format!("Frequency configuration failed: {error}"))?;

        sdr.set_bandwidth(0)
            .map_err(|error| format!("Bandwidth configuration failed: {error}"))?;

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

        let reader = sdr
            .start_streaming()
            .map_err(|error| format!("Failed to start IQ streaming: {error}"))?;
        let control = reader.control_handle();

        println!("[HARDWARE] {} opened device {}", self.name(), device_index);

        Ok(Box::new(RsRtlIqStream {
            reader,
            control,
            _device: sdr,
        }))
    }
}
