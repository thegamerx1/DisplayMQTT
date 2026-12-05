//! Deterministic Win32 boundary for native-backend regression tests on any OS.
//! In production windows.rs always links the real user32/DXVA2 entry points.
#![allow(non_snake_case)]

use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct Api {
    next_token: usize,
    live: BTreeMap<usize, usize>, // physical token -> logical display
    destroyed: Vec<usize>,
    fail_acquisition: Option<usize>,
    brightness: BTreeMap<usize, u32>,
}
thread_local! {
    static API: RefCell<Api> = RefCell::new(Api::default());
}
pub(super) fn reset() {
    API.with(|api| *api.borrow_mut() = Api::default());
}
pub(super) fn fail_acquisition_for(logical: usize) {
    API.with(|api| api.borrow_mut().fail_acquisition = Some(logical));
}
pub(super) fn destroyed() -> Vec<usize> {
    API.with(|api| {
        let mut tokens = api.borrow().destroyed.clone();
        tokens.sort_unstable();
        tokens
    })
}
pub(super) fn live_handles() -> usize {
    API.with(|api| api.borrow().live.len())
}
fn wide_into(target: &mut [u16], value: &str) {
    for (slot, unit) in target.iter_mut().zip(value.encode_utf16()) {
        *slot = unit;
    }
}
pub(super) unsafe fn EnumDisplayMonitors(
    _: Handle,
    _: *const Rect,
    callback: Option<unsafe extern "system" fn(Handle, Handle, *mut Rect, isize) -> i32>,
    data: isize,
) -> i32 {
    for logical in [1, 2] {
        if unsafe { callback.unwrap()(logical as Handle, ptr::null_mut(), ptr::null_mut(), data) }
            == 0
        {
            return 0;
        }
    }
    1
}
pub(super) unsafe fn GetMonitorInfoW(logical: Handle, info: *mut MonitorInfo) -> i32 {
    wide_into(
        &mut unsafe { &mut *info }.device,
        &format!("DISPLAY{}", logical as usize),
    );
    1
}
pub(super) unsafe fn EnumDisplayDevicesW(
    device: *const u16,
    index: u32,
    result: *mut DisplayDevice,
    _: u32,
) -> i32 {
    if index != 0 {
        return 0;
    }
    // Our GetMonitorInfoW returns DISPLAY1/2, each with a unique active PnP path.
    let logical = unsafe { *device.add(7) } - u16::from(b'0');
    let result = unsafe { &mut *result };
    result.flags = 1;
    wide_into(&mut result.id, &format!("test-display-{logical}"));
    1
}
pub(super) unsafe fn GetNumberOfPhysicalMonitorsFromHMONITOR(_: Handle, count: *mut u32) -> i32 {
    unsafe { *count = 1 };
    1
}
pub(super) unsafe fn GetPhysicalMonitorsFromHMONITOR(
    logical: Handle,
    count: u32,
    result: *mut PhysicalMonitor,
) -> i32 {
    assert_eq!(count, 1);
    API.with(|api| {
        let mut api = api.borrow_mut();
        let logical = logical as usize;
        if api.fail_acquisition == Some(logical) {
            return 0;
        }
        let token = api.next_token;
        api.next_token += 1;
        api.live.insert(token, logical);
        let result = unsafe { &mut *result };
        result.handle = token as Handle;
        wide_into(&mut result.description, &format!("Test monitor {logical}"));
        1
    })
}
pub(super) unsafe fn DestroyPhysicalMonitor(handle: Handle) -> i32 {
    API.with(|api| {
        let mut api = api.borrow_mut();
        assert!(api.live.remove(&(handle as usize)).is_some());
        api.destroyed.push(handle as usize);
    });
    1
}
const CAPS: &[u8] = b"(vcp(10 12 D6(01 04 05)))\0";
pub(super) unsafe fn GetCapabilitiesStringLength(_: Handle, length: *mut u32) -> i32 {
    unsafe { *length = CAPS.len() as u32 };
    1
}
pub(super) unsafe fn CapabilitiesRequestAndCapabilitiesReply(
    _: Handle,
    result: *mut c_char,
    length: u32,
) -> i32 {
    assert_eq!(length as usize, CAPS.len());
    unsafe { ptr::copy_nonoverlapping(CAPS.as_ptr().cast(), result, CAPS.len()) };
    1
}
pub(super) unsafe fn GetVCPFeatureAndVCPFeatureReply(
    handle: Handle,
    code: u8,
    kind: *mut i32,
    current: *mut u32,
    maximum: *mut u32,
) -> i32 {
    API.with(|api| {
        let api = api.borrow();
        let Some(logical) = api.live.get(&(handle as usize)) else {
            return 0;
        };
        let (value, max) = match code {
            0x10 => (*api.brightness.get(logical).unwrap_or(&15), 100),
            0x12 => (50, 100),
            0xD6 => (1, 5),
            _ => return 0,
        };
        unsafe {
            *kind = 0;
            *current = value;
            *maximum = max;
        }
        1
    })
}
pub(super) unsafe fn SetVCPFeature(handle: Handle, code: u8, value: u32) -> i32 {
    API.with(|api| {
        let mut api = api.borrow_mut();
        let Some(logical) = api.live.get(&(handle as usize)).copied() else {
            return 0;
        };
        if code == 0x10 {
            api.brightness.insert(logical, value);
        }
        1
    })
}
