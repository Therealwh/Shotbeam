use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::PWSTR;

use crate::ForegroundProcess;

struct ProcessHandle(HANDLE);

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub(crate) fn same_executable(left: &OsStr, right: &OsStr) -> bool {
    let wide = |value: &OsStr| {
        value
            .encode_wide()
            .map(|unit| {
                if unit == u16::from(b'/') {
                    u16::from(b'\\')
                } else {
                    unit
                }
            })
            .collect::<Vec<_>>()
    };
    // Both slices remain valid for this synchronous comparison.
    unsafe { CompareStringOrdinal(&wide(left), &wide(right), true) == CSTR_EQUAL }
}

pub(crate) fn foreground_process() -> Option<ForegroundProcess> {
    // Only the current foreground window and limited process metadata are queried.
    let window = unsafe { GetForegroundWindow() };
    if window.0.is_null() {
        return None;
    }
    let mut process_id = 0;
    if unsafe { GetWindowThreadProcessId(window, Some(&mut process_id)) } == 0 || process_id == 0 {
        return None;
    }
    let process = process_by_id(process_id)?;
    // The foreground may have changed while the process metadata was being read.
    (unsafe { GetForegroundWindow() } == window).then_some(process)
}

pub(crate) fn process_by_id(process_id: u32) -> Option<ForegroundProcess> {
    let process = ProcessHandle(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?
    });
    let mut path = vec![0; 32_768];
    let mut length = path.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        )
        .ok()?;
    }
    if length == 0 {
        return None;
    }
    let executable = PathBuf::from(OsString::from_wide(&path[..length as usize]));

    let (mut creation, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        GetProcessTimes(process.0, &mut creation, &mut exit, &mut kernel, &mut user).ok()?;
    }
    let started_at = process_creation_time(creation)?;
    Some(ForegroundProcess {
        process_id,
        executable,
        started_at,
    })
}

fn process_creation_time(time: FILETIME) -> Option<SystemTime> {
    const WINDOWS_TO_UNIX_EPOCH: u64 = 116_444_736_000_000_000;
    let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    let since_unix_epoch = ticks.checked_sub(WINDOWS_TO_UNIX_EPOCH)?;
    UNIX_EPOCH.checked_add(Duration::new(
        since_unix_epoch / 10_000_000,
        (since_unix_epoch % 10_000_000) as u32 * 100,
    ))
}
