#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdrDeviceInfo {
    pub index: usize,
    pub id: String,
    pub driver: String,
    pub name: String,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub vendor_id: u16,
    pub product_id: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrequencyHz(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleRate(pub u32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReceiverConfig {
    pub center_frequency: FrequencyHz,
    pub sample_rate: SampleRate,
    pub gain_db: Option<f32>,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        Self {
            center_frequency: FrequencyHz(100_000_000),
            sample_rate: SampleRate(2_400_000),
            gain_db: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiverState {
    Disconnected,
    Idle,
    Running,
    Error,
}

#[derive(Debug, Clone)]
pub struct DeviceDescriptor {
    pub name: String,
    pub serial: Option<String>,
    pub manufacturer: Option<String>,
}
