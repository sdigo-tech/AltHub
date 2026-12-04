//! List Windows Dynamic Lighting (LampArray) devices by name only.
//!
//! LampArrays of Logitech devices are exposed as virtual HID devices
//! (`HID_DEVICE_SYSTEM_VHF`) whose IDs carry no VID/PID, so a protected device cannot be told
//! apart before opening it. Opening a LampArray exchanges reports with the hardware, so this
//! module never opens any of them: it only enumerates names and IDs.

use anyhow::Result;
use serde::Serialize;
use windows::Devices::Enumeration::DeviceInformation;
use windows::Devices::Lights::LampArray;

#[derive(Serialize, Debug, Clone)]
pub struct Lamps {
    pub name: String,
    pub id: String,
}

pub fn list() -> Result<Vec<Lamps>> {
    super::com_init();
    let selector = LampArray::GetDeviceSelector()?;
    let infos = DeviceInformation::FindAllAsyncAqsFilter(&selector)?.get()?;
    let mut out = Vec::new();
    for i in 0..infos.Size()? {
        let info = infos.GetAt(i)?;
        out.push(Lamps { name: info.Name()?.to_string(), id: info.Id()?.to_string() });
    }
    Ok(out)
}
