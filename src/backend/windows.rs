//! DXVA2 DDC/CI backend. The blocking worker is the sole owner of its handles.
use super::{Backend, BackendError};
use crate::{
    identity::stable_hash,
    model::{Capabilities, Feature, MonitorDescriptor, RawValue},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{c_char, c_void},
    mem::size_of,
    ptr,
};

type Handle = *mut c_void;
#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
    device: [u16; 32],
}
#[repr(C)]
struct DisplayDevice {
    size: u32,
    name: [u16; 32],
    description: [u16; 128],
    flags: u32,
    id: [u16; 128],
    key: [u16; 128],
}
#[repr(C)]
struct PhysicalMonitor {
    handle: Handle,
    description: [u16; 128],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayMonitors(
        hdc: Handle,
        clip: *const Rect,
        callback: Option<unsafe extern "system" fn(Handle, Handle, *mut Rect, isize) -> i32>,
        data: isize,
    ) -> i32;
    fn GetMonitorInfoW(monitor: Handle, info: *mut MonitorInfo) -> i32;
    fn EnumDisplayDevicesW(
        device: *const u16,
        index: u32,
        result: *mut DisplayDevice,
        flags: u32,
    ) -> i32;
}
#[link(name = "dxva2")]
unsafe extern "system" {
    fn GetNumberOfPhysicalMonitorsFromHMONITOR(monitor: Handle, count: *mut u32) -> i32;
    fn GetPhysicalMonitorsFromHMONITOR(
        monitor: Handle,
        count: u32,
        result: *mut PhysicalMonitor,
    ) -> i32;
    fn DestroyPhysicalMonitor(monitor: Handle) -> i32;
    fn GetCapabilitiesStringLength(monitor: Handle, length: *mut u32) -> i32;
    fn CapabilitiesRequestAndCapabilitiesReply(
        monitor: Handle,
        result: *mut c_char,
        length: u32,
    ) -> i32;
    fn GetVCPFeatureAndVCPFeatureReply(
        monitor: Handle,
        code: u8,
        kind: *mut i32,
        current: *mut u32,
        maximum: *mut u32,
    ) -> i32;
    fn SetVCPFeature(monitor: Handle, code: u8, value: u32) -> i32;
}

// Store an opaque handle token, never a borrowed pointer to Rust memory. Moving
// this owning wrapper into the single DDC worker is safe; it is not Clone/Copy.
struct OwnedMonitor(isize);
impl OwnedMonitor {
    fn raw(&self) -> Handle {
        self.0 as Handle
    }
}
impl Drop for OwnedMonitor {
    fn drop(&mut self) {
        unsafe {
            DestroyPhysicalMonitor(self.raw());
        }
    }
}
struct Entry {
    descriptor: MonitorDescriptor,
    handle: OwnedMonitor,
    ranges: BTreeMap<Feature, u32>,
}
#[derive(Default)]
pub struct WindowsBackend {
    monitors: BTreeMap<String, Entry>,
    cache: BTreeMap<String, Capabilities>,
}
impl WindowsBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Backend for WindowsBackend {
    fn enumerate(&mut self) -> Result<Vec<MonitorDescriptor>, BackendError> {
        let logical = logical_monitors()?;
        let mut next: BTreeMap<String, Entry> = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        for token in logical {
            let (path, name, handle) = match candidate(token as Handle) {
                Ok(Some(candidate)) => candidate,
                Ok(None) => continue,
                Err(error) => {
                    log::warn!("Skipping a Windows monitor: {error}");
                    continue;
                }
            };
            let id = format!("monitor-{}", stable_hash(&path));
            if ambiguous.contains(&id) {
                continue;
            }
            if next.contains_key(&id) {
                next.remove(&id);
                ambiguous.insert(id.clone());
                log::error!("Ambiguous monitor identity {id}; neither monitor will be controlled");
                continue;
            }
            let mut capabilities = self.cache.get(&id).cloned().unwrap_or_default();
            if !self.cache.contains_key(&id)
                || !(capabilities.brightness || capabilities.contrast || capabilities.power)
            {
                if let Ok(text) = capability_string(&handle) {
                    capabilities.merge(&crate::capabilities::parse(&text));
                }
            }
            // Probe unknown controls because firmware capabilities may be incomplete.
            for feature in Feature::ALL {
                if !capabilities.supports(feature) && read_vcp(&handle, feature).is_ok() {
                    match feature {
                        Feature::Brightness => capabilities.brightness = true,
                        Feature::Contrast => capabilities.contrast = true,
                        Feature::Power => capabilities.power = true,
                    }
                }
            }
            if self.cache.len() < 128 || self.cache.contains_key(&id) {
                self.cache.insert(id.clone(), capabilities.clone());
            }
            next.insert(
                id.clone(),
                Entry {
                    descriptor: MonitorDescriptor {
                        id,
                        name,
                        device_path: path,
                        capabilities,
                    },
                    handle,
                    ranges: BTreeMap::new(),
                },
            );
        }
        // Successful re-enumeration replaces all old acquisitions atomically.
        self.monitors = next;
        Ok(self
            .monitors
            .values()
            .map(|m| m.descriptor.clone())
            .collect())
    }
    fn read(&mut self, id: &str, feature: Feature) -> Result<RawValue, BackendError> {
        let entry = self
            .monitors
            .get_mut(id)
            .ok_or_else(|| BackendError::new("Monitor is not currently enumerable"))?;
        let raw = read_vcp(&entry.handle, feature)?;
        entry.ranges.insert(feature, raw.maximum);
        Ok(raw)
    }
    fn write(&mut self, id: &str, feature: Feature, value: u32) -> Result<(), BackendError> {
        let entry = self
            .monitors
            .get(id)
            .ok_or_else(|| BackendError::new("Monitor is not currently enumerable"))?;
        // The engine authorizes support against the durable monitor inventory.
        // In particular, a write-only wake may work while a fresh D6 read fails.
        if value > u16::MAX as u32 {
            return Err(BackendError::new("Unsupported control or VCP value"));
        }
        if feature == Feature::Power {
            if !matches!(value, 1 | 4 | 5) {
                return Err(BackendError::new(
                    "Power accepts only the configured on/off modes",
                ));
            }
            let allowed = &entry.descriptor.capabilities.power_off_values;
            if value != 1 && !allowed.is_empty() && !allowed.contains(&value) {
                return Err(BackendError::new(
                    "Power-off mode was not advertised by this monitor",
                ));
            }
        } else {
            let maximum = entry.ranges.get(&feature).copied().unwrap_or(0);
            if maximum == 0 || value > maximum {
                return Err(BackendError::new(
                    "VCP value exceeds the monitor's current range",
                ));
            }
        }
        // SAFETY: the acquired handle is owned, feature is allowlisted, and the
        // native value has been checked against the current monitor range.
        if unsafe { SetVCPFeature(entry.handle.raw(), feature.code(), value) } == 0 {
            return Err(win_error("SetVCPFeature"));
        }
        Ok(())
    }
}

struct EnumContext {
    handles: Vec<isize>,
    overflow: bool,
}
unsafe extern "system" fn collect(monitor: Handle, _: Handle, _: *mut Rect, data: isize) -> i32 {
    // SAFETY: EnumDisplayMonitors invokes this synchronously while context lives.
    let context = unsafe { &mut *(data as *mut EnumContext) };
    if context.handles.len() >= 64 {
        context.overflow = true;
        return 0;
    }
    context.handles.push(monitor as isize);
    1
}
fn logical_monitors() -> Result<Vec<isize>, BackendError> {
    let mut context = EnumContext {
        handles: Vec::with_capacity(64),
        overflow: false,
    };
    let success = unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(collect),
            (&mut context as *mut EnumContext) as isize,
        )
    };
    if context.overflow {
        return Err(BackendError::new("More than 64 logical monitors reported"));
    }
    if success == 0 {
        return Err(win_error("EnumDisplayMonitors"));
    }
    Ok(context.handles)
}
fn candidate(logical: Handle) -> Result<Option<(String, String, OwnedMonitor)>, BackendError> {
    let mut info = MonitorInfo {
        size: size_of::<MonitorInfo>() as u32,
        monitor: Rect::default(),
        work: Rect::default(),
        flags: 0,
        device: [0; 32],
    };
    if unsafe { GetMonitorInfoW(logical, &mut info) } == 0 {
        return Err(win_error("GetMonitorInfoW"));
    }
    let mut count = 0;
    if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(logical, &mut count) } == 0 {
        return Err(win_error("GetNumberOfPhysicalMonitorsFromHMONITOR"));
    }
    if count == 0 {
        return Ok(None);
    }
    if count != 1 {
        return Err(BackendError::new(
            "Multiple physical monitors behind one HMONITOR; refusing ambiguous control",
        ));
    }
    let mut chosen = None;
    let mut terminated = false;
    for index in 0..64 {
        let mut device = DisplayDevice {
            size: size_of::<DisplayDevice>() as u32,
            name: [0; 32],
            description: [0; 128],
            flags: 0,
            id: [0; 128],
            key: [0; 128],
        };
        // Flag 1 = EDD_GET_DEVICE_INTERFACE_NAME. DeviceID is the PnP monitor
        // interface path, not an EDID serial number.
        if unsafe { EnumDisplayDevicesW(info.device.as_ptr(), index, &mut device, 1) } == 0 {
            terminated = true;
            break;
        }
        if device.flags & 1 == 0 {
            continue;
        }
        if chosen.is_some() {
            return Err(BackendError::new(
                "Multiple active monitor interfaces; refusing ambiguous control",
            ));
        }
        chosen = Some(device);
    }
    if !terminated {
        return Err(BackendError::new(
            "Monitor interface enumeration exceeded its bound",
        ));
    }
    let Some(device) = chosen else {
        return Err(BackendError::new("No unique active PnP monitor interface"));
    };
    let interface = wide(&device.id);
    let key = wide(&device.key);
    let path = if !interface.is_empty() {
        interface.to_ascii_lowercase()
    } else if !key.is_empty() {
        format!("registry:{}", key.to_ascii_lowercase())
    } else {
        return Err(BackendError::new("No persistent monitor device path"));
    };
    let mut record = PhysicalMonitor {
        handle: ptr::null_mut(),
        description: [0; 128],
    };
    if unsafe { GetPhysicalMonitorsFromHMONITOR(logical, 1, &mut record) } == 0 {
        return Err(win_error("GetPhysicalMonitorsFromHMONITOR"));
    }
    if record.handle.is_null() {
        return Err(BackendError::new(
            "DXVA2 returned a null physical monitor handle",
        ));
    }
    let handle = OwnedMonitor(record.handle as isize);
    let mut name = wide(&record.description);
    if name.is_empty() {
        name = wide(&device.description);
    }
    if name.is_empty() {
        name = "Monitor".into();
    }
    Ok(Some((path, name, handle)))
}
fn capability_string(handle: &OwnedMonitor) -> Result<String, BackendError> {
    let mut length = 0;
    if unsafe { GetCapabilitiesStringLength(handle.raw(), &mut length) } == 0 {
        return Err(win_error("GetCapabilitiesStringLength"));
    }
    if !(2..=65536).contains(&length) {
        return Err(BackendError::new("Invalid DDC/CI capabilities length"));
    }
    let mut bytes = vec![0u8; length as usize];
    if unsafe {
        CapabilitiesRequestAndCapabilitiesReply(handle.raw(), bytes.as_mut_ptr().cast(), length)
    } == 0
    {
        return Err(win_error("CapabilitiesRequestAndCapabilitiesReply"));
    }
    let end = bytes.iter().position(|v| *v == 0).unwrap_or(bytes.len());
    Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
}
fn read_vcp(handle: &OwnedMonitor, feature: Feature) -> Result<RawValue, BackendError> {
    let (mut kind, mut current, mut maximum) = (0, 0, 0);
    if unsafe {
        GetVCPFeatureAndVCPFeatureReply(
            handle.raw(),
            feature.code(),
            &mut kind,
            &mut current,
            &mut maximum,
        )
    } == 0
    {
        return Err(win_error("GetVCPFeatureAndVCPFeatureReply"));
    }
    Ok(RawValue { current, maximum })
}
fn wide(value: &[u16]) -> String {
    String::from_utf16_lossy(&value[..value.iter().position(|v| *v == 0).unwrap_or(value.len())])
}
fn win_error(operation: &str) -> BackendError {
    BackendError::new(format!("{operation}: {}", std::io::Error::last_os_error()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ffi_records_match_the_win32_abi() {
        assert_eq!(size_of::<Rect>(), 16);
        assert_eq!(size_of::<MonitorInfo>(), 104);
        assert_eq!(size_of::<DisplayDevice>(), 840);
        assert_eq!(size_of::<PhysicalMonitor>(), size_of::<Handle>() + 256);
    }
}
