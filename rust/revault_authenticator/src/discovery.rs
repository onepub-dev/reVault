//! FIDO HID discovery reads device metadata only. Windows authentication still
//! goes through WebAuthn, irrespective of which devices are visible here.
use crate::{Error, Result};
use async_hid::{Device, HidBackend};
use futures_lite::{future::block_on, StreamExt};

pub(super) fn devices() -> Result<Vec<Device>> {
    // Linux may have no hidraw class until a HID driver is loaded.
    #[cfg(target_os = "linux")]
    if !std::path::Path::new("/sys/class/hidraw").try_exists()? {
        return Ok(Vec::new());
    }
    block_on(async {
        let backend = HidBackend::default();
        let devices = backend
            .enumerate()
            .await
            .map_err(|err| Error::Hid(err.to_string()))?;
        Ok(devices
            .filter(|d| d.usage_page == 0xf1d0 && d.usage_id == 1)
            .collect()
            .await)
    })
}

pub(super) fn describe(device: &Device) -> String {
    format!(
        "{:?} {:?} ({:04x}:{:04x})",
        device.manufacturer.as_deref().unwrap_or("USB"),
        device.name,
        device.vendor_id,
        device.product_id
    )
}

/// List visible FIDO HID devices without opening a Vault or testing enrolments.
pub fn connected_devices() -> Result<Vec<String>> {
    Ok(devices()?.iter().map(describe).collect())
}
