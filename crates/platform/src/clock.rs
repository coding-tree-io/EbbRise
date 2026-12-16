use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Input::{
    GetRegisteredRawInputDevices, RAWINPUTDEVICE, RIDEV_INPUTSINK, RegisterRawInputDevices,
};

const HUNDRED_NS_PER_MS: u64 = 10_000;
static RAW_INPUT_READY: AtomicBool = AtomicBool::new(false);
static LAST_RAW_INPUT: AtomicU32 = AtomicU32::new(0);
static INPUT_WINDOW: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static REGISTRATION_WARNING: Once = Once::new();

pub(crate) fn register_input(window: HWND) {
    INPUT_WINDOW.store(window.0, Ordering::Relaxed);
    let devices = [2, 6].map(|usage| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: window,
    });
    // SAFETY: both device entries and their target window are valid.
    match unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32) } {
        Ok(()) => {
            record_input();
            RAW_INPUT_READY.store(true, Ordering::Release);
        }
        Err(error) => {
            RAW_INPUT_READY.store(false, Ordering::Release);
            REGISTRATION_WARNING.call_once(|| {
                tracing::warn!(%error, "raw input registration failed; using Windows idle time");
            });
        }
    }
}

/// Windows keeps one Raw Input target per device class in a process, and Slint's winit event
/// loop registers its own window after ours: take the mouse and keyboard back when that happens.
fn keep_input() {
    let ours = HWND(INPUT_WINDOW.load(Ordering::Relaxed));
    let mut devices = [RAWINPUTDEVICE::default(); 8];
    let mut count = devices.len() as u32;
    // SAFETY: `devices` holds `count` writable entries of the size passed.
    let found = unsafe {
        GetRegisteredRawInputDevices(
            Some(devices.as_mut_ptr()),
            &mut count,
            size_of::<RAWINPUTDEVICE>() as u32,
        )
    };
    let registered = devices.get(..found as usize).unwrap_or(&[]);
    let owned = [2, 6].iter().all(|&usage| {
        registered.iter().any(|device| {
            device.usUsagePage == 1 && device.usUsage == usage && device.hwndTarget == ours
        })
    });
    if !owned {
        tracing::info!("another window took mouse and keyboard Raw Input; registering again");
        register_input(ours);
    }
}

pub(crate) fn record_input() {
    // SAFETY: no arguments.
    LAST_RAW_INPUT.store(unsafe { GetTickCount() }, Ordering::Relaxed);
}

/// Milliseconds the PC has been awake since boot.
///
/// Sleep time is excluded, so a deadline keeps its remaining time across sleep, like
/// upstream's `correctScheduler` (ADR 0001, R3).
pub fn awake_ms() -> i64 {
    let mut hundred_ns = 0u64;
    // SAFETY: `hundred_ns` is a valid, writable u64; the call cannot fail with it.
    let _ = unsafe { QueryUnbiasedInterruptTime(&mut hundred_ns) };
    (hundred_ns / HUNDRED_NS_PER_MS) as i64
}

/// Milliseconds since the last keyboard or mouse input in this session; 0 if unknown.
pub fn idle_ms() -> i64 {
    if RAW_INPUT_READY.load(Ordering::Acquire) {
        keep_input();
    }
    if RAW_INPUT_READY.load(Ordering::Acquire) {
        let last_input = LAST_RAW_INPUT.load(Ordering::Relaxed);
        // SAFETY: no arguments. Both ticks wrap at the same 32-bit boundary.
        return i64::from(unsafe { GetTickCount() }.wrapping_sub(last_input));
    }
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a valid LASTINPUTINFO with `cbSize` set, as the API requires.
    if unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        // Both are 32-bit tick counts; wrapping_sub stays right across the 49-day wrap.
        // SAFETY: no arguments.
        i64::from(unsafe { GetTickCount() }.wrapping_sub(info.dwTime))
    } else {
        0
    }
}
