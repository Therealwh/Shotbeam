use crate::pixels::{MAX_IMAGE_BYTES, zeroed_image};
use crate::windows_backend::{
    AttachedMonitor, DpiContext, attached_monitors, bounds_size, check_texture_budget,
    frame_from_rgb, on_worker, physical_rect, read_texture, remaining, texture_desc,
};
use crate::{CaptureError, CapturedFrame, MonitorId};
use std::mem::size_of;
use std::time::{Duration, Instant};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
    QueryDisplayConfig,
};
use windows::Win32::Foundation::{
    E_ACCESSDENIED, E_NOINTERFACE, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, WIN32_ERROR,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
    DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_ROTATE90,
    DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_DENIED, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
    DXGI_ERROR_NOT_FOUND, DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_UNSUPPORTED,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTPUT_DESC1, IDXGIAdapter1,
    IDXGIFactory1, IDXGIOutput5, IDXGIOutput6, IDXGIOutputDuplication,
};
use windows::core::{HRESULT, Interface};

pub(crate) fn capture(
    id: Option<MonitorId>,
    start: Instant,
    timeout: Duration,
) -> Result<CapturedFrame, CaptureError> {
    on_worker(move || capture_monitor(id.as_ref(), start, timeout))
}

fn capture_monitor(
    id: Option<&MonitorId>,
    start: Instant,
    timeout: Duration,
) -> Result<CapturedFrame, CaptureError> {
    remaining(start, timeout)?;
    let _dpi = DpiContext::physical()?;
    let monitor = select_monitor(id)?;
    let bounds = monitor.info.bounds;
    let (width, height) = bounds_size(bounds).ok_or(CaptureError::MonitorUnavailable)?;
    let deadline = || remaining(start, timeout);

    // SAFETY: The binding requests a typed factory interface and owns its COM reference.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| duplication_error("CreateDXGIFactory1", e))?;
    let (adapter, output) = find_output(&factory, &monitor, deadline)?;
    let initial = output_state(&factory, &output, &monitor)?;
    let (raw_width, raw_height) = raw_size(width, height, initial.Rotation)?;
    check_texture_budget(
        raw_height,
        raw_width
            .checked_mul(4)
            .ok_or(CaptureError::FrameTooLarge)?,
        MAX_IMAGE_BYTES,
    )?;
    deadline()?;
    let (device, context) = create_device(&adapter)?;
    let output5: IDXGIOutput5 = output
        .cast()
        .map_err(|e| duplication_error("Get IDXGIOutput5", e))?;
    deadline()?;
    // Let DXGI hand back native HDR formats so we can reject them before readback.
    // Asking for BGRA alone would allow implicit conversion on a mode change.
    let formats = [
        DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R16G16B16A16_FLOAT,
    ];
    // SAFETY: The device was created on this output's adapter and the format list is live.
    let duplication = unsafe { output5.DuplicateOutput1(&device, 0, &formats) }
        .map_err(|e| duplication_error("DuplicateOutput1", e))?;
    // SAFETY: The duplication object is live. GetDesc fills its typed descriptor.
    let desc = unsafe { duplication.GetDesc() };
    if desc.Rotation != initial.Rotation {
        return Err(CaptureError::MonitorUnavailable);
    }
    validate_sdr_format(desc.ModeDesc.Format)?;

    let (acquired, resource) = loop {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        let wait_ms = acquire_wait_ms(deadline()?);
        // SAFETY: Both out parameters are writable. There is no outstanding frame.
        unsafe { duplication.AcquireNextFrame(wait_ms, &mut info, &mut resource) }
            .map_err(|e| duplication_error("AcquireNextFrame", e))?;
        // Arm cleanup immediately, including malformed success responses and early returns.
        let acquired = AcquiredFrame(Some(&duplication));
        deadline()?;
        reject_protected_content(&info)?;
        if info.LastPresentTime != 0 {
            break (acquired, resource);
        }
        // Pointer-only updates are not desktop frames. Release the current resource
        // and keep waiting under the original deadline, with no session restart.
        drop(resource);
        acquired.release()?;
    };
    let (layout, rgb) = {
        let resource = resource.ok_or(CaptureError::FrameUnavailable)?;
        let texture: ID3D11Texture2D = resource
            .cast()
            .map_err(|e| duplication_error("Get duplicated desktop texture", e))?;
        let desc = texture_desc(&texture);
        validate_sdr_format(desc.Format)?;
        if (desc.Width, desc.Height) != (raw_width, raw_height) {
            return Err(CaptureError::MonitorUnavailable);
        }
        let content = (
            i32::try_from(raw_width).map_err(|_| CaptureError::FrameTooLarge)?,
            i32::try_from(raw_height).map_err(|_| CaptureError::FrameTooLarge)?,
        );
        read_texture(
            (&texture, desc),
            (&device, &context),
            content,
            (start, timeout),
            Some(MAX_IMAGE_BYTES),
        )
        .map_err(|error| match error {
            CaptureError::Native { operation, code } => map_error(operation, HRESULT(code)),
            error => error,
        })?
    };
    acquired.release()?;
    drop(duplication);

    // Recheck identity, rotation and color mode before delivering the frame.
    deadline()?;
    let current = select_monitor(id)?;
    if current.handle != monitor.handle || current.info != monitor.info {
        return Err(CaptureError::MonitorUnavailable);
    }
    let final_output = output_state(&factory, &output, &current)?;
    if final_output.Rotation != initial.Rotation {
        return Err(CaptureError::MonitorUnavailable);
    }
    let rgb = orient_rgb(layout.width, layout.height, initial.Rotation, rgb)?;
    deadline()?;
    frame_from_rgb(width, height, &rgb, Some(bounds))
}

fn select_monitor(id: Option<&MonitorId>) -> Result<AttachedMonitor, CaptureError> {
    attached_monitors()?
        .into_iter()
        .find(|monitor| match id {
            Some(id) => monitor.info.id == *id,
            None => monitor.info.is_primary,
        })
        .ok_or(match id {
            Some(_) => CaptureError::MonitorUnavailable,
            None => CaptureError::PrimaryMonitorUnavailable,
        })
}

fn find_output(
    factory: &IDXGIFactory1,
    monitor: &AttachedMonitor,
    deadline: impl Fn() -> Result<Duration, CaptureError>,
) -> Result<(IDXGIAdapter1, IDXGIOutput6), CaptureError> {
    for adapter_index in 0..u32::MAX {
        deadline()?;
        // SAFETY: The live factory returns an owned adapter reference for a valid index.
        let adapter = match unsafe { factory.EnumAdapters1(adapter_index) } {
            Ok(adapter) => adapter,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => return Err(duplication_error("EnumAdapters1", e)),
        };
        for output_index in 0..u32::MAX {
            deadline()?;
            // SAFETY: The live adapter returns an owned output reference for a valid index.
            let output = match unsafe { adapter.EnumOutputs(output_index) } {
                Ok(output) => output,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(duplication_error("EnumOutputs", e)),
            };
            // SAFETY: The output is live and the OS initializes the descriptor.
            let desc = unsafe { output.GetDesc() }
                .map_err(|e| duplication_error("IDXGIOutput::GetDesc", e))?;
            if desc.AttachedToDesktop.as_bool()
                && desc.Monitor == monitor.handle
                && same_display_name(&desc.DeviceName, &monitor.info.id)
            {
                return Ok((
                    adapter,
                    output
                        .cast()
                        .map_err(|e| duplication_error("Get IDXGIOutput6", e))?,
                ));
            }
        }
    }
    Err(CaptureError::DesktopDuplicationUnavailable)
}

fn output_state(
    factory: &IDXGIFactory1,
    output: &IDXGIOutput6,
    monitor: &AttachedMonitor,
) -> Result<DXGI_OUTPUT_DESC1, CaptureError> {
    // SAFETY: Both objects are live and GetDesc1 uses a typed out parameter.
    let desc = unsafe { output.GetDesc1() }.map_err(|e| duplication_error("GetDesc1", e))?;
    if !desc.AttachedToDesktop.as_bool()
        || desc.Monitor != monitor.handle
        || !same_display_name(&desc.DeviceName, &monitor.info.id)
        || physical_rect(desc.DesktopCoordinates) != monitor.info.bounds
    {
        return Err(CaptureError::MonitorUnavailable);
    }
    validate_sdr_color_space(desc.ColorSpace, desc.BitsPerColor)?;
    // Independently reject Windows Advanced Color, including wide-gamut SDR
    // desktops that can still have an SDR wire format.
    verify_advanced_color_off(&monitor.info.id)?;
    // SAFETY: The factory is live. An invalidated snapshot must not be reused.
    if !unsafe { factory.IsCurrent() }.as_bool() {
        return Err(CaptureError::MonitorUnavailable);
    }
    Ok(desc)
}

fn same_display_name(units: &[u16], id: &MonitorId) -> bool {
    units
        .iter()
        .copied()
        .take_while(|&unit| unit != 0)
        .eq(id.as_str().encode_utf16())
}

pub(crate) fn verify_advanced_color_off(id: &MonitorId) -> Result<(), CaptureError> {
    let (mut path_count, mut mode_count) = (0, 0);
    // SAFETY: Both counts point to writable storage.
    display_config_result("GetDisplayConfigBufferSizes", unsafe {
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
    })?;
    // Cap topology allocations independently from the texture budget.
    if path_count == 0 || mode_count == 0 || path_count > 4096 || mode_count > 4096 {
        return Err(CaptureError::DesktopDuplicationColorStateUnknown);
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
    // SAFETY: The arrays have the capacities declared by the lengths and remain live.
    display_config_result("QueryDisplayConfig", unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        )
    })?;
    let paths = paths
        .get(..path_count as usize)
        .ok_or(CaptureError::DesktopDuplicationColorStateUnknown)?;
    let mut found = false;
    for path in paths {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        // SAFETY: The packet starts with its header, which names the type and full writable size.
        display_config_result(
            "Get display source name",
            WIN32_ERROR(unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } as u32),
        )?;
        if !same_display_name(&source.viewGdiDeviceName, id) {
            continue;
        }
        // A cloned source can have multiple targets. All matching targets must be SDR.
        found = true;
        let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                size: size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            ..Default::default()
        };
        // SAFETY: The packet starts with its header, which names the type and full writable size.
        display_config_result(
            "Get display Advanced Color state",
            WIN32_ERROR(unsafe { DisplayConfigGetDeviceInfo(&mut color.header) } as u32),
        )?;
        // SAFETY: The successful query initialized the u32 bitfield in this union.
        validate_advanced_color(unsafe { color.Anonymous.value })?;
    }
    if !found {
        return Err(CaptureError::DesktopDuplicationColorStateUnknown);
    }
    Ok(())
}

fn display_config_result(operation: &'static str, error: WIN32_ERROR) -> Result<(), CaptureError> {
    match error {
        ERROR_SUCCESS => Ok(()),
        ERROR_INSUFFICIENT_BUFFER => Err(CaptureError::MonitorUnavailable),
        error => match map_error(operation, HRESULT::from_win32(error.0)) {
            denied @ CaptureError::PermissionDenied { .. } => Err(denied),
            _ => Err(CaptureError::DesktopDuplicationColorStateUnknown),
        },
    }
}

fn create_device(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    let (mut device, mut context) = (None, None);
    // SAFETY: The adapter is live and both out parameters point to writable storage.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(|e| duplication_error("D3D11CreateDevice for DXGI output", e))?;
    device
        .zip(context)
        .ok_or(CaptureError::DesktopDuplicationUnavailable)
}

struct AcquiredFrame<'a>(Option<&'a IDXGIOutputDuplication>);

impl AcquiredFrame<'_> {
    fn release(mut self) -> Result<(), CaptureError> {
        self.release_inner()
    }

    fn release_inner(&mut self) -> Result<(), CaptureError> {
        if let Some(duplication) = self.0.take() {
            // SAFETY: The guard exists only for one successful acquisition. `take` ensures
            // each acquired frame is released once, including when a subsequent call fails.
            unsafe { duplication.ReleaseFrame() }
                .map_err(|e| duplication_error("ReleaseFrame", e))?;
        }
        Ok(())
    }
}

impl Drop for AcquiredFrame<'_> {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

pub(crate) fn acquire_wait_ms(remaining: Duration) -> u32 {
    // INFINITE is u32::MAX. Floor sub-millisecond durations to a nonblocking poll.
    remaining.as_millis().min(u128::from(u32::MAX - 1)) as u32
}

pub(crate) fn reject_protected_content(info: &DXGI_OUTDUPL_FRAME_INFO) -> Result<(), CaptureError> {
    if info.ProtectedContentMaskedOut.as_bool() {
        return Err(CaptureError::ProtectedContent);
    }
    Ok(())
}

pub(crate) fn validate_sdr_format(format: DXGI_FORMAT) -> Result<(), CaptureError> {
    match format {
        DXGI_FORMAT_B8G8R8A8_UNORM => Ok(()),
        DXGI_FORMAT_R10G10B10A2_UNORM | DXGI_FORMAT_R16G16B16A16_FLOAT => {
            Err(CaptureError::DesktopDuplicationNonSdr)
        }
        _ => Err(CaptureError::UnexpectedTexture),
    }
}

pub(crate) fn validate_sdr_color_space(
    color_space: DXGI_COLOR_SPACE_TYPE,
    bits_per_color: u32,
) -> Result<(), CaptureError> {
    if color_space != DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 {
        return Err(CaptureError::DesktopDuplicationNonSdr);
    }
    if bits_per_color == 0 {
        return Err(CaptureError::DesktopDuplicationColorStateUnknown);
    }
    Ok(())
}

pub(crate) fn validate_advanced_color(flags: u32) -> Result<(), CaptureError> {
    // DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO flags from wingdi.h.
    const ADVANCED_COLOR_ENABLED: u32 = 1 << 1;
    const WIDE_COLOR_ENFORCED: u32 = 1 << 2;
    if flags & (ADVANCED_COLOR_ENABLED | WIDE_COLOR_ENFORCED) != 0 {
        return Err(CaptureError::DesktopDuplicationNonSdr);
    }
    Ok(())
}

fn raw_size(
    width: u32,
    height: u32,
    rotation: DXGI_MODE_ROTATION,
) -> Result<(u32, u32), CaptureError> {
    match rotation {
        DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_ROTATE180 => Ok((width, height)),
        DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270 => Ok((height, width)),
        _ => Err(CaptureError::DesktopDuplicationUnavailable),
    }
}

pub(crate) fn orient_rgb(
    width: u32,
    height: u32,
    rotation: DXGI_MODE_ROTATION,
    rgb: Vec<u8>,
) -> Result<Vec<u8>, CaptureError> {
    if rotation == DXGI_MODE_ROTATION_IDENTITY {
        return Ok(rgb);
    }
    let (oriented_width, _) = raw_size(width, height, rotation)?;
    let mut oriented = zeroed_image(rgb.len())?;
    for (i, pixel) in rgb.as_chunks::<3>().0.iter().enumerate() {
        let (x, y) = (i % width as usize, i / width as usize);
        let (dest_x, dest_y) = match rotation {
            DXGI_MODE_ROTATION_ROTATE90 => (height as usize - 1 - y, x),
            DXGI_MODE_ROTATION_ROTATE180 => (width as usize - 1 - x, height as usize - 1 - y),
            DXGI_MODE_ROTATION_ROTATE270 => (y, width as usize - 1 - x),
            _ => unreachable!("rotation was validated"),
        };
        let dest = (dest_y * oriented_width as usize + dest_x) * 3;
        oriented[dest..dest + 3].copy_from_slice(pixel);
    }
    Ok(oriented)
}

pub(crate) fn duplication_error(
    operation: &'static str,
    error: windows::core::Error,
) -> CaptureError {
    map_error(operation, error.code())
}

fn map_error(operation: &'static str, code: HRESULT) -> CaptureError {
    match code {
        E_ACCESSDENIED | DXGI_ERROR_ACCESS_DENIED => CaptureError::PermissionDenied {
            operation,
            code: code.0,
        },
        DXGI_ERROR_WAIT_TIMEOUT => CaptureError::Timeout,
        DXGI_ERROR_ACCESS_LOST | DXGI_ERROR_SESSION_DISCONNECTED => CaptureError::SourceClosed,
        E_NOINTERFACE | DXGI_ERROR_UNSUPPORTED => CaptureError::DesktopDuplicationUnavailable,
        DXGI_ERROR_NOT_CURRENTLY_AVAILABLE => CaptureError::DesktopDuplicationBusy,
        DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET => CaptureError::SourceClosed,
        _ => CaptureError::Native {
            operation,
            code: code.0,
        },
    }
}
