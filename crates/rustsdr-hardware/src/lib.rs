use rs_rtl::DeviceDescriptors;
use rustsdr_core::SdrDeviceInfo;

mod backend;

pub use backend::{IqStream, RsRtlBackend, SdrBackend};

/// Discover connected RTL-SDR receivers.
///
/// This only enumerates USB devices.
/// It does not open or initialize the tuner.
pub fn discover_rtl_devices() -> Result<Vec<SdrDeviceInfo>, String> {
    let descriptors = DeviceDescriptors::new().map_err(|error| error.to_string())?;

    let devices = descriptors
        .iter()
        .map(|device| {
            let name = device
                .product
                .clone()
                .unwrap_or_else(|| "RTL-SDR Receiver".to_string());

            let id = device
                .serial
                .clone()
                .unwrap_or_else(|| format!("{}:{}", device.bus, device.address));

            SdrDeviceInfo {
                index: device.index,
                id,
                driver: "rs-rtl".to_string(),
                name,
                manufacturer: device.manufacturer.clone(),
                product: device.product.clone(),
                serial: device.serial.clone(),
                vendor_id: device.vendor_id,
                product_id: device.product_id,
            }
        })
        .collect();

    Ok(devices)
}
