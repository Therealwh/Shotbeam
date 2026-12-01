use crate::pixels::{BgraLayout, encode_rgb, zeroed_image};
use crate::{
    CaptureCapabilities, CaptureError, CaptureRequest, CaptureSource, CapturedFrame,
    CapturedMonitor, CursorPolicy, MonitorId, PhysicalBounds, Platform,
};
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};
use windows::Foundation::{
    Metadata::{ApiInformation, IApiInformationStatics},
    TypedEventHandler,
};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCapturePicker,
    GraphicsCaptureSession, IDirect3D11CaptureFramePoolStatics2, IGraphicsCaptureSessionStatics,
};
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{
    E_ABORT, E_ACCESSDENIED, E_NOINTERFACE, HWND, LPARAM, POINT, RECT, REGDB_E_CLASSNOTREG,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_FLAG_DO_NOT_WAIT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::{
    Common::DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ERROR_WAS_STILL_DRAWING, IDXGIDevice,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::System::Com::{
    APTTYPE, APTTYPE_MAINSTA, APTTYPE_STA, APTTYPEQUALIFIER, CoGetApartmentType,
    CoGetObjectContext, CoIncrementMTAUsage, ComCallData, IContextCallback,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::{
    Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
    Graphics::Capture::IGraphicsCaptureItemInterop,
    RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RO_INIT_TYPE, RoActivateInstance,
    RoGetActivationFactory, RoInitialize, RoUninitialize,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Shell::IInitializeWithWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    MONITORINFOF_PRIMARY,
};
use windows::core::{
    AgileReference, GUID, HRESULT, HSTRING, IUnknown, Interface, RuntimeName, Type, h,
};
use windows_future::{AsyncOperationCompletedHandler, AsyncStatus, IAsyncOperation};

pub(crate) fn capabilities() -> Result<CaptureCapabilities, CaptureError> {
    on_wgc_worker(probe)
}

pub(crate) fn capture(
    request: CaptureRequest,
    start: Instant,
) -> Result<CapturedFrame, CaptureError> {
    on_wgc_worker(move || capture_frame(request, start, wait_for_event))
}

#[cfg(test)]
pub(crate) fn capture_with_frame_timeout(
    request: CaptureRequest,
) -> Result<CapturedFrame, CaptureError> {
    let start = Instant::now();
    on_wgc_worker(move || {
        let mut reached_wait = false;
        let result = capture_frame(request, start, |_, _, _| {
            reached_wait = true;
            // Enter the same bounded wait after StartCapture without delivering the frame signal.
            let (_sender, receiver) = mpsc::sync_channel(1);
            wait_for_event(&receiver, Instant::now(), Duration::from_millis(20))
        });
        assert!(
            reached_wait,
            "timeout fixture must start the native session"
        );
        result
    })
}

fn on_wgc_worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CaptureError> + Send + 'static,
) -> Result<T, CaptureError> {
    static MTA_USAGE: OnceLock<Result<(), HRESULT>> = OnceLock::new();
    on_worker(move || {
        // GraphicsCapture.dll can still have native callbacks in flight after a
        // session closes. Retain one MTA usage reference for the process so the
        // last capture worker leaving its apartment cannot unload the server.
        // SAFETY: This worker has initialized WinRT in the MTA. The usage
        // reference intentionally stays active until process exit.
        let usage = *MTA_USAGE.get_or_init(|| {
            unsafe { CoIncrementMTAUsage() }
                .map(|_| ())
                .map_err(|error| error.code())
        });
        usage.map_err(|code| {
            native(
                "CoIncrementMTAUsage",
                windows::core::Error::from_hresult(code),
            )
        })?;
        work()
    })
}

pub(crate) fn on_worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CaptureError> + Send + 'static,
) -> Result<T, CaptureError> {
    // Own the MTA and immediate context on one thread independently of the caller's apartment.
    thread::Builder::new()
        .name("shotbeam-capture".into())
        .spawn(move || {
            let _apartment = Apartment::initialize(RO_INIT_MULTITHREADED)?;
            work()
        })
        .map_err(CaptureError::WorkerStart)?
        .join()
        .map_err(|_| CaptureError::WorkerPanicked)?
}

struct Apartment;

impl Apartment {
    fn initialize(kind: RO_INIT_TYPE) -> Result<Self, CaptureError> {
        // SAFETY: The guard balances a successful initialization on this thread.
        unsafe { RoInitialize(kind) }.map_err(|e| native("RoInitialize", e))?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: The guard is dropped on the same thread, after the WinRT resources.
        unsafe { RoUninitialize() };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PickedItem {
    context: AgileReference<IContextCallback>,
    item: AgileReference<GraphicsCaptureItem>,
}

enum CaptureItem {
    Local(GraphicsCaptureItem),
    Picked(PickedItem),
}

impl CaptureItem {
    fn with_item<T: Send>(
        &self,
        work: impl FnOnce(&GraphicsCaptureItem) -> Result<T, CaptureError> + Send,
    ) -> Result<T, CaptureError> {
        match self {
            Self::Local(item) => work(item),
            Self::Picked(picked) => {
                let context = picked
                    .context
                    .resolve()
                    .map_err(|e| native("Resolve picker context", e))?;
                in_picker_context(&context, || {
                    let item = picked
                        .item
                        .resolve()
                        .map_err(|e| native("Resolve picker item", e))?;
                    work(&item)
                })
            }
        }
    }
}

fn in_picker_context<T: Send, F: FnOnce() -> Result<T, CaptureError> + Send>(
    context: &IContextCallback,
    work: F,
) -> Result<T, CaptureError> {
    // This IID is recommended by IContextCallback for calls into an application STA.
    const NO_STA_REENTRANCY: GUID = GUID::from_u128(0x0a299774_3e4e_fc42_1d9d_72cee105ca57);
    struct Call<F, T> {
        work: Option<F>,
        result: Result<T, CaptureError>,
    }
    unsafe extern "system" fn invoke<T: Send, F: FnOnce() -> Result<T, CaptureError> + Send>(
        data: *mut ComCallData,
    ) -> HRESULT {
        // SAFETY: ContextCallback calls us synchronously with the live Call pointer below.
        let call = unsafe { &mut *((*data).pUserDefined.cast::<Call<F, T>>()) };
        if let Some(work) = call.work.take() {
            call.result =
                catch_unwind(AssertUnwindSafe(work)).unwrap_or(Err(CaptureError::WorkerPanicked));
        }
        HRESULT(0)
    }
    let mut call = Call {
        work: Some(work),
        result: Err(CaptureError::FrameUnavailable),
    };
    let data = ComCallData {
        pUserDefined: (&mut call as *mut Call<F, T>).cast(),
        ..Default::default()
    };
    // SAFETY: The stack payload stays live for this synchronous call. Work and its result
    // can cross threads, and the callback catches unwinding at the FFI boundary.
    unsafe {
        context.ContextCallback(
            Some(invoke::<T, F>),
            &data,
            &NO_STA_REENTRANCY,
            5,
            None::<&IUnknown>,
        )
    }
    .map_err(|e| native("Enter picker context", e))?;
    call.result
}

pub(crate) struct PendingPicker {
    operation: Option<IAsyncOperation<GraphicsCaptureItem>>,
    receiver: Receiver<Result<PickedItem, CaptureError>>,
    owner_thread: u32,
}

pub(crate) fn start_system_picker(owner_hwnd: isize) -> Result<PendingPicker, CaptureError> {
    let owner = HWND(owner_hwnd as *mut _);
    // SAFETY: The query accepts an arbitrary HWND value and reports zero for invalid handles.
    let owner_thread = unsafe { GetWindowThreadProcessId(owner, None) };
    if owner_thread == 0 {
        return Err(CaptureError::InvalidPickerOwner);
    }
    // SAFETY: The thread ID query has no preconditions.
    if owner_thread != unsafe { GetCurrentThreadId() } {
        return Err(CaptureError::PickerWrongThread);
    }
    // The owner needs an existing STA that remains initialized and pumps the async picker.
    let (mut kind, mut qualifier) = (APTTYPE::default(), APTTYPEQUALIFIER::default());
    // SAFETY: Both out parameters refer to initialized, writable storage.
    if unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }.is_err()
        || (kind != APTTYPE_STA && kind != APTTYPE_MAINSTA)
    {
        return Err(CaptureError::PickerWrongThread);
    }
    let _apartment = Apartment::initialize(RO_INIT_SINGLETHREADED)?;
    // SAFETY: The STA is initialized and this runtime class supports activation.
    let picker: GraphicsCapturePicker =
        unsafe { RoActivateInstance(&HSTRING::from(GraphicsCapturePicker::NAME)) }
            .and_then(|instance| instance.cast())
            .map_err(|error| match error.code() {
                E_NOINTERFACE | REGDB_E_CLASSNOTREG => CaptureError::CaptureUnavailable,
                _ => native("Activate GraphicsCapturePicker", error),
            })?;
    let init: IInitializeWithWindow = picker
        .cast()
        .map_err(|e| native("Get picker owner interop", e))?;
    // SAFETY: The HWND belongs to this thread and remains owned by the caller.
    unsafe { init.Initialize(owner) }.map_err(|e| native("Initialize picker owner", e))?;
    let operation = picker
        .PickSingleItemAsync()
        .map_err(|e| native("PickSingleItemAsync", e))?;
    let (sender, receiver) = mpsc::sync_channel(1);
    if let Err(error) = operation.SetCompleted(&AsyncOperationCompletedHandler::new(
        move |operation, status| {
            let result = operation
                .as_ref()
                .ok_or(CaptureError::FrameUnavailable)
                .and_then(|operation| picker_result(operation, status));
            let _ = sender.try_send(result);
            Ok(())
        },
    )) {
        let _ = operation.Cancel();
        return Err(native("Register picker completion", error));
    }
    Ok(PendingPicker {
        operation: Some(operation),
        receiver,
        owner_thread,
    })
}

fn picker_result(
    operation: &IAsyncOperation<GraphicsCaptureItem>,
    status: AsyncStatus,
) -> Result<PickedItem, CaptureError> {
    if status == AsyncStatus::Canceled {
        return Err(CaptureError::Cancelled);
    }
    let mut item = std::ptr::null_mut();
    // SAFETY: This is the completed operation. GetResults returns an owned item, or a null
    // pointer when the dialog is dismissed. The generated wrapper rejects null ABI values.
    unsafe { (operation.vtable().GetResults)(operation.as_raw(), &mut item).ok() }.map_err(
        |error| {
            if error.code() == E_ABORT {
                CaptureError::Cancelled
            } else {
                native("Get picker result", error)
            }
        },
    )?;
    if item.is_null() {
        return Err(CaptureError::Cancelled);
    }
    // SAFETY: GetResults transferred a non-null GraphicsCaptureItem reference to us.
    let item = unsafe { GraphicsCaptureItem::from_raw(item) };
    // The Windows 10 picker can return an item that advertises agility but still
    // rejects calls from the MTA. Keep item calls in the completion context.
    // SAFETY: GetResults ran in this initialized COM context.
    let context = unsafe { CoGetObjectContext::<IContextCallback>() }
        .and_then(|context| AgileReference::new(&context))
        .map_err(|e| native("Marshal picker context", e))?;
    let item = AgileReference::new(&item).map_err(|e| native("Marshal picker item", e))?;
    Ok(PickedItem { context, item })
}

impl PendingPicker {
    pub(crate) fn wait(
        mut self,
        start: Instant,
        timeout: Duration,
    ) -> Result<PickedItem, CaptureError> {
        // SAFETY: The thread ID query has no preconditions.
        if self.owner_thread == unsafe { GetCurrentThreadId() } {
            return Err(CaptureError::PickerWrongThread);
        }
        let _apartment = Apartment::initialize(RO_INIT_MULTITHREADED)?;
        let result = wait_for_event(&self.receiver, start, timeout);
        if let Some(operation) = self.operation.take() {
            if result.is_ok() {
                let _ = operation.Close();
            } else {
                let _ = operation.Cancel();
            }
        }
        result?
    }
}

impl Drop for PendingPicker {
    fn drop(&mut self) {
        if let Some(operation) = &self.operation {
            let _ = operation.Cancel();
        }
    }
}

fn probe() -> Result<CaptureCapabilities, CaptureError> {
    let supported = wgc_supported()?;
    let primary_monitor = supported && pool_factory()?.is_some() && monitor_factory()?.is_some();
    let cursor_control = primary_monitor && cursor_control_supported()?;
    Ok(CaptureCapabilities {
        platform: Platform::Windows,
        primary_monitor,
        cursor_control,
    })
}

fn wgc_supported() -> Result<bool, CaptureError> {
    if let Some(session) = activation::<GraphicsCaptureSession, IGraphicsCaptureSessionStatics>(
        "Get capture session factory",
    )? {
        let mut supported = false;
        // SAFETY: Call the factory's typed IsSupported method with a writable Boolean out parameter.
        unsafe { (session.vtable().IsSupported)(session.as_raw(), &mut supported).ok() }
            .map_err(|e| native("GraphicsCaptureSession::IsSupported", e))?;
        Ok(supported)
    } else {
        Ok(false)
    }
}

fn activation<C: RuntimeName, I: Interface>(
    operation: &'static str,
) -> Result<Option<I>, CaptureError> {
    // SAFETY: The worker has initialized WinRT and the binding uses the requested interface IID.
    // Keep these factories scoped to the worker apartment. On Windows 10, the generated static
    // helpers' process-wide cache can retain an invalid factory after the last MTA thread exits.
    match unsafe { RoGetActivationFactory::<I>(&HSTRING::from(C::NAME)) } {
        Ok(factory) => Ok(Some(factory)),
        Err(e) if e.code() == E_NOINTERFACE || e.code() == REGDB_E_CLASSNOTREG => Ok(None),
        Err(e) => Err(native(operation, e)),
    }
}

fn monitor_factory() -> Result<Option<IGraphicsCaptureItemInterop>, CaptureError> {
    activation::<GraphicsCaptureItem, _>("Get GraphicsCaptureItem interop factory")
}

fn pool_factory() -> Result<Option<IDirect3D11CaptureFramePoolStatics2>, CaptureError> {
    activation::<Direct3D11CaptureFramePool, _>("Get free-threaded frame pool factory")
}

fn cursor_control_supported() -> Result<bool, CaptureError> {
    let Some(api) =
        activation::<ApiInformation, IApiInformationStatics>("Get API metadata factory")?
    else {
        return Ok(false);
    };
    let session = h!("Windows.Graphics.Capture.GraphicsCaptureSession");
    let property = h!("IsCursorCaptureEnabled");
    let mut present = false;
    // SAFETY: The HSTRING ABI handles are live through the call and `present` is writable.
    unsafe {
        (api.vtable().IsPropertyPresent)(
            api.as_raw(),
            std::mem::transmute_copy(session),
            std::mem::transmute_copy(property),
            &mut present,
        )
        .ok()
    }
    .map_err(|e| native("Check IsCursorCaptureEnabled API", e))?;
    Ok(present)
}

fn create_pool(
    device: &IDirect3DDevice,
    size: SizeInt32,
) -> Result<Direct3D11CaptureFramePool, CaptureError> {
    let factory = pool_factory()?.ok_or(CaptureError::CaptureUnavailable)?;
    let mut raw = std::ptr::null_mut();
    // SAFETY: The device and factory are live, and `raw` receives the owned frame pool reference.
    unsafe {
        (factory.vtable().CreateFreeThreaded)(
            factory.as_raw(),
            device.as_raw(),
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            size,
            &mut raw,
        )
        .and_then(|| Direct3D11CaptureFramePool::from_abi(raw))
    }
    .map_err(|e| native("CreateFreeThreaded", e))
}

fn capture_frame(
    request: CaptureRequest,
    start: Instant,
    wait: impl FnOnce(&Receiver<Event>, Instant, Duration) -> Result<Event, CaptureError>,
) -> Result<CapturedFrame, CaptureError> {
    remaining(start, request.timeout)?;
    if !wgc_supported()? || pool_factory()?.is_none() {
        return Err(CaptureError::CaptureUnavailable);
    }
    if request.cursor != CursorPolicy::SystemDefault && !cursor_control_supported()? {
        return Err(CaptureError::UnsupportedCursorPolicy);
    }
    let (item, bounds, monitor) = match request.source {
        CaptureSource::PrimaryMonitor => {
            let monitor = primary_monitor()?;
            verify_monitor_sdr(&monitor.info.id, start, request.timeout)?;
            (
                CaptureItem::Local(monitor_item(monitor.handle)?),
                Some(monitor.info.bounds),
                Some(monitor),
            )
        }
        CaptureSource::Monitor(id)
        | CaptureSource::Active(crate::ActiveTarget(ActiveTarget::Monitor(id))) => {
            let monitor = attached_monitors()?
                .into_iter()
                .find(|entry| entry.info.id == id)
                .ok_or(CaptureError::MonitorUnavailable)?;
            verify_monitor_sdr(&monitor.info.id, start, request.timeout)?;
            (
                CaptureItem::Local(monitor_item(monitor.handle)?),
                Some(monitor.info.bounds),
                Some(monitor),
            )
        }
        CaptureSource::Active(crate::ActiveTarget(ActiveTarget::Window {
            handle,
            thread,
            process,
        })) => {
            let window = HWND(handle as *mut _);
            if window_identity(window) != Some((thread, process)) {
                return Err(CaptureError::SourceClosed);
            }
            let factory = monitor_factory()?.ok_or(CaptureError::CaptureUnavailable)?;
            // SAFETY: The HWND just passed validation and the OS revalidates it in this call.
            let item = unsafe { factory.CreateForWindow::<GraphicsCaptureItem>(window) }
                .map_err(|e| native("CreateForWindow", e))?;
            let bounds = window_bounds(window);
            if window_identity(window) != Some((thread, process)) {
                return Err(CaptureError::SourceClosed);
            }
            (CaptureItem::Local(item), bounds, None)
        }
        CaptureSource::AllMonitors => return capture_all(request.cursor, start, request.timeout),
        CaptureSource::Picked(crate::PickedTarget(item)) => (CaptureItem::Picked(item), None, None),
    };
    let device = create_device()?;
    let (layout, rgb) = capture_item(item, request.cursor, &device, start, request.timeout, wait)?;
    if let Some(monitor) = monitor {
        let _dpi = DpiContext::physical()?;
        if monitor_info(monitor.handle)?.as_ref() != Some(&monitor.info) {
            return Err(CaptureError::MonitorUnavailable);
        }
        verify_monitor_sdr(&monitor.info.id, start, request.timeout)?;
    }
    frame_from_rgb(
        layout.width,
        layout.height,
        &rgb,
        bounds.filter(|bounds| bounds_size(*bounds) == Some((layout.width, layout.height))),
    )
}

fn verify_monitor_sdr(
    id: &MonitorId,
    start: Instant,
    timeout: Duration,
) -> Result<(), CaptureError> {
    remaining(start, timeout)?;
    crate::desktop_duplication::verify_advanced_color_off(id)?;
    remaining(start, timeout)?;
    Ok(())
}

fn monitor_item(handle: HMONITOR) -> Result<GraphicsCaptureItem, CaptureError> {
    let factory = monitor_factory()?.ok_or(CaptureError::CaptureUnavailable)?;
    // SAFETY: The handle came from Win32 monitor enumeration and the OS revalidates it here.
    unsafe { factory.CreateForMonitor(handle) }.map_err(|e| native("CreateForMonitor", e))
}

pub(crate) fn frame_from_rgb(
    width: u32,
    height: u32,
    rgb: &[u8],
    source_bounds: Option<PhysicalBounds>,
) -> Result<CapturedFrame, CaptureError> {
    Ok(CapturedFrame {
        png: encode_rgb(width, height, rgb)?,
        width,
        height,
        source_bounds,
    })
}

pub(crate) fn bounds_size(bounds: PhysicalBounds) -> Option<(u32, u32)> {
    let width = u32::try_from(i64::from(bounds.right) - i64::from(bounds.left)).ok()?;
    let height = u32::try_from(i64::from(bounds.bottom) - i64::from(bounds.top)).ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

fn capture_all(
    cursor: CursorPolicy,
    start: Instant,
    timeout: Duration,
) -> Result<CapturedFrame, CaptureError> {
    let monitors = attached_monitors()?;
    for monitor in &monitors {
        verify_monitor_sdr(&monitor.info.id, start, timeout)?;
    }
    let bounds = monitors
        .iter()
        .skip(1)
        .fold(monitors[0].info.bounds, |union, monitor| {
            let bounds = monitor.info.bounds;
            PhysicalBounds {
                left: union.left.min(bounds.left),
                top: union.top.min(bounds.top),
                right: union.right.max(bounds.right),
                bottom: union.bottom.max(bounds.bottom),
            }
        });
    let (width, height) = bounds_size(bounds).ok_or(CaptureError::FrameTooLarge)?;
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|len| len.checked_mul(3))
        .ok_or(CaptureError::FrameTooLarge)?;
    let mut canvas = zeroed_image(len)?;
    remaining(start, timeout)?;
    let device = create_device()?;
    // Paint the primary last if the monitor rectangles overlap.
    for monitor in monitors.iter().rev() {
        verify_monitor_sdr(&monitor.info.id, start, timeout)?;
        let item = CaptureItem::Local(monitor_item(monitor.handle)?);
        let (layout, rgb) = capture_item(item, cursor, &device, start, timeout, wait_for_event)?;
        verify_monitor_sdr(&monitor.info.id, start, timeout)?;
        let monitor_bounds = monitor.info.bounds;
        if bounds_size(monitor_bounds) != Some((layout.width, layout.height)) {
            return Err(CaptureError::MonitorUnavailable);
        }
        blit_monitor(
            &mut canvas,
            bounds,
            width,
            monitor_bounds,
            layout.width,
            &rgb,
        );
    }
    remaining(start, timeout)?;
    let current = attached_monitors()?;
    if !monitors
        .iter()
        .map(|entry| &entry.info)
        .eq(current.iter().map(|entry| &entry.info))
    {
        return Err(CaptureError::MonitorUnavailable);
    }
    for monitor in &current {
        verify_monitor_sdr(&monitor.info.id, start, timeout)?;
    }
    frame_from_rgb(width, height, &canvas, Some(bounds))
}

pub(crate) fn blit_monitor(
    canvas: &mut [u8],
    bounds: PhysicalBounds,
    width: u32,
    monitor: PhysicalBounds,
    monitor_width: u32,
    rgb: &[u8],
) {
    // The desktop union contains every monitor, including those left or above the primary.
    let x = (i64::from(monitor.left) - i64::from(bounds.left)) as usize;
    let y = (i64::from(monitor.top) - i64::from(bounds.top)) as usize;
    for (row, pixels) in rgb.chunks_exact(monitor_width as usize * 3).enumerate() {
        let offset = ((y + row) * width as usize + x) * 3;
        canvas[offset..offset + pixels.len()].copy_from_slice(pixels);
    }
}

fn capture_item(
    item: CaptureItem,
    cursor: CursorPolicy,
    device: &CaptureDevice,
    start: Instant,
    timeout: Duration,
    wait: impl FnOnce(&Receiver<Event>, Instant, Duration) -> Result<Event, CaptureError>,
) -> Result<(BgraLayout, Vec<u8>), CaptureError> {
    remaining(start, timeout)?;
    let size = item.with_item(|item| {
        item.Size()
            .map_err(|e| native("GraphicsCaptureItem::Size", e))
    })?;
    BgraLayout::validate_size(
        (size.Width, size.Height),
        (i32::MAX as u32, i32::MAX as u32),
    )?;

    let pool = create_pool(&device.winrt, size)?;
    let mut resources = Session {
        pool,
        item,
        session: None,
        frame_token: None,
        closed_token: None,
    };
    let (sender, receiver) = mpsc::sync_channel(2);
    let frame_sender = sender.clone();
    resources.frame_token = Some(
        resources
            .pool
            .FrameArrived(&TypedEventHandler::new(move |_, _| {
                let _ = frame_sender.try_send(Event::Frame);
                Ok(())
            }))
            .map_err(|e| native("Register FrameArrived", e))?,
    );
    resources.item.with_item(|item| {
        let session = resources
            .pool
            .CreateCaptureSession(item)
            .map_err(|e| native("CreateCaptureSession", e))?;
        resources.session = Some(session.clone());
        match cursor {
            CursorPolicy::SystemDefault => (),
            CursorPolicy::Include | CursorPolicy::Exclude => session
                .SetIsCursorCaptureEnabled(cursor == CursorPolicy::Include)
                .map_err(|e| native("SetIsCursorCaptureEnabled", e))?,
        }
        // Leave IsBorderRequired at its system default.
        resources.closed_token = Some(
            item.Closed(&TypedEventHandler::new(move |_, _| {
                let _ = sender.try_send(Event::Closed);
                Ok(())
            }))
            .map_err(|e| native("Register capture source Closed", e))?,
        );
        remaining(start, timeout)?;
        session
            .StartCapture()
            .map_err(|e| native("StartCapture", e))
    })?;
    let pixels = {
        let frame = match wait(&receiver, start, timeout)? {
            Event::Frame => Frame(
                resources
                    .pool
                    .TryGetNextFrame()
                    .map_err(|e| native("TryGetNextFrame", e))?,
            ),
            Event::Closed => return Err(CaptureError::SourceClosed),
        };
        read_frame(&frame.0, &device.d3d, &device.context, start, timeout)?
    };
    drop(resources);
    Ok(pixels)
}

pub(crate) struct AttachedMonitor {
    pub(crate) handle: HMONITOR,
    pub(crate) info: CapturedMonitor,
}

pub(crate) fn enumerate_monitors() -> Result<Vec<CapturedMonitor>, CaptureError> {
    Ok(attached_monitors()?
        .into_iter()
        .map(|entry| entry.info)
        .collect())
}

pub(crate) fn attached_monitors() -> Result<Vec<AttachedMonitor>, CaptureError> {
    let _dpi = DpiContext::physical()?;
    let mut monitors: Vec<AttachedMonitor> = Vec::new();
    // SAFETY: EnumDisplayMonitors calls collect_monitor synchronously with this context pointer.
    if !unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM((&mut monitors as *mut Vec<AttachedMonitor>) as isize),
        )
    }
    .as_bool()
        || monitors.is_empty()
    {
        return Err(CaptureError::MonitorUnavailable);
    }
    monitors.sort_unstable_by(|a, b| {
        b.info
            .is_primary
            .cmp(&a.info.is_primary)
            .then_with(|| a.info.id.as_str().cmp(b.info.id.as_str()))
    });
    Ok(monitors)
}

unsafe extern "system" fn collect_monitor(
    handle: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> windows::core::BOOL {
    match monitor_info(handle) {
        Ok(Some(info)) => {
            // SAFETY: This is the live, exclusive context pointer passed to EnumDisplayMonitors.
            let monitors = unsafe { &mut *(data.0 as *mut Vec<AttachedMonitor>) };
            monitors.push(AttachedMonitor { handle, info });
            true.into()
        }
        Ok(None) => true.into(), // Skip pseudo-monitors without a display device name.
        Err(_) => false.into(),
    }
}

fn monitor_info(handle: HMONITOR) -> Result<Option<CapturedMonitor>, CaptureError> {
    if handle.is_invalid() {
        return Err(CaptureError::MonitorUnavailable);
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW starts with MONITORINFO. cbSize tells Windows how much it can write.
    if !unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) }.as_bool() {
        return Err(CaptureError::MonitorUnavailable);
    }
    let name = String::from_utf16(
        info.szDevice
            .split(|&unit| unit == 0)
            .next()
            .unwrap_or_default(),
    )
    .map_err(|_| CaptureError::InvalidMonitorId)?;
    let Ok(id) = name.parse() else {
        return Ok(None);
    };
    let bounds = physical_rect(info.monitorInfo.rcMonitor);
    if bounds_size(bounds).is_none() {
        return Err(CaptureError::MonitorUnavailable);
    }
    Ok(Some(CapturedMonitor {
        id,
        bounds,
        is_primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ActiveTarget {
    Monitor(MonitorId),
    Window {
        handle: isize,
        thread: u32,
        process: u32,
    },
}

pub(crate) fn sample_active_monitor() -> Result<ActiveTarget, CaptureError> {
    let _dpi = DpiContext::physical()?;
    let mut point = POINT::default();
    // SAFETY: The position out parameter is writable and MonitorFromPoint takes the value.
    unsafe { GetCursorPos(&mut point) }.map_err(|e| native("GetCursorPos", e))?;
    let handle = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
    let monitor = monitor_info(handle)?.ok_or(CaptureError::MonitorUnavailable)?;
    Ok(ActiveTarget::Monitor(monitor.id))
}

pub(crate) fn sample_active_window() -> Result<ActiveTarget, CaptureError> {
    // SAFETY: This query has no preconditions and can return a null HWND.
    let window = unsafe { GetForegroundWindow() };
    let (thread, process) = window_identity(window).ok_or(CaptureError::ActiveTargetUnavailable)?;
    Ok(ActiveTarget::Window {
        handle: window.0 as isize,
        thread,
        process,
    })
}

fn window_identity(window: HWND) -> Option<(u32, u32)> {
    let mut process = 0;
    // SAFETY: All queries accept an arbitrary HWND. The process ID out parameter is writable.
    unsafe {
        let thread = GetWindowThreadProcessId(window, Some(&mut process));
        (thread != 0
            && process != 0
            && IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool())
        .then_some((thread, process))
    }
}

fn window_bounds(window: HWND) -> Option<PhysicalBounds> {
    let mut rect = RECT::default();
    // SAFETY: DWMWA_EXTENDED_FRAME_BOUNDS writes a RECT in physical screen coordinates.
    unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    }
    .ok()?;
    Some(physical_rect(rect))
}

pub(crate) fn physical_rect(rect: RECT) -> PhysicalBounds {
    PhysicalBounds {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

fn primary_monitor() -> Result<AttachedMonitor, CaptureError> {
    let _dpi = DpiContext::physical()?;
    // SAFETY: Win32 receives a point by value.
    let handle = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    let info = monitor_info(handle)
        .map_err(|_| CaptureError::PrimaryMonitorUnavailable)?
        .filter(|info| info.is_primary)
        .ok_or(CaptureError::PrimaryMonitorUnavailable)?;
    Ok(AttachedMonitor { handle, info })
}

pub(crate) struct DpiContext(DPI_AWARENESS_CONTEXT);

impl DpiContext {
    pub(crate) fn physical() -> Result<Self, CaptureError> {
        // SAFETY: A successful change is scoped to this call by the guard.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_invalid() {
            return Err(native(
                "Set physical DPI context",
                windows::core::Error::from_thread(),
            ));
        }
        Ok(Self(previous))
    }
}

impl Drop for DpiContext {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: This DPI context was previously active on the calling thread.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

struct CaptureDevice {
    d3d: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

fn create_device() -> Result<CaptureDevice, CaptureError> {
    let (mut device, mut context) = (None, None);
    // SAFETY: Both out parameters point to writable storage of the appropriate interface type.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(|e| native("D3D11CreateDevice", e))?;
    let device: ID3D11Device = device.ok_or(CaptureError::CaptureUnavailable)?;
    let context = context.ok_or(CaptureError::CaptureUnavailable)?;
    let multithread: ID3D11Multithread = context
        .cast()
        .map_err(|e| native("Get ID3D11Multithread", e))?;
    // SAFETY: Enable the context's own lock before handing the device to the free-threaded pool.
    let _ = unsafe { multithread.SetMultithreadProtected(true) };
    let dxgi: IDXGIDevice = device.cast().map_err(|e| native("Get IDXGIDevice", e))?;
    // SAFETY: The IDXGIDevice is the valid interface of this D3D11 device.
    let wrapped = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
        .and_then(|device| device.cast())
        .map_err(|e| native("Wrap DXGI device for WinRT", e))?;
    Ok(CaptureDevice {
        d3d: device,
        context,
        winrt: wrapped,
    })
}

struct Session {
    pool: Direct3D11CaptureFramePool,
    item: CaptureItem,
    session: Option<GraphicsCaptureSession>,
    frame_token: Option<i64>,
    closed_token: Option<i64>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Handlers only enqueue notifications, so revoking them cannot wait for this thread.
        if let Some(token) = self.frame_token {
            let _ = self.pool.RemoveFrameArrived(token);
        }
        if let Some(session) = self.session.take() {
            let _ = self.item.with_item(|item| {
                if let Some(token) = self.closed_token {
                    let _ = item.RemoveClosed(token);
                }
                let _ = session.Close();
                Ok(())
            });
        }
        let _ = self.pool.Close();
    }
}

struct Frame(Direct3D11CaptureFrame);

impl Drop for Frame {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

enum Event {
    Frame,
    Closed,
}

pub(crate) fn remaining(start: Instant, timeout: Duration) -> Result<Duration, CaptureError> {
    let remaining = timeout.saturating_sub(start.elapsed());
    if remaining.is_zero() {
        Err(CaptureError::Timeout)
    } else {
        Ok(remaining)
    }
}

pub(crate) fn wait_for_event<T>(
    receiver: &Receiver<T>,
    start: Instant,
    timeout: Duration,
) -> Result<T, CaptureError> {
    let result = receiver.recv_timeout(remaining(start, timeout)?);
    match result {
        Ok(event) => {
            remaining(start, timeout)?;
            Ok(event)
        }
        Err(RecvTimeoutError::Timeout) => Err(CaptureError::Timeout),
        Err(RecvTimeoutError::Disconnected) => Err(CaptureError::FrameUnavailable),
    }
}

fn read_frame(
    frame: &Direct3D11CaptureFrame,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    start: Instant,
    timeout: Duration,
) -> Result<(BgraLayout, Vec<u8>), CaptureError> {
    let content = frame
        .ContentSize()
        .map_err(|e| native("Get ContentSize", e))?;
    let content = (content.Width, content.Height);
    let surface = frame
        .Surface()
        .map_err(|e| native("Get capture frame surface", e))?;
    let access: IDirect3DDxgiInterfaceAccess = surface
        .cast()
        .map_err(|e| native("Get DXGI surface access", e))?;
    // SAFETY: The capture surface is alive, and GetInterface queries the texture's interface ID.
    let src: ID3D11Texture2D =
        unsafe { access.GetInterface() }.map_err(|e| native("Get capture texture", e))?;
    read_texture(
        (&src, texture_desc(&src)),
        (device, context),
        content,
        (start, timeout),
        None,
    )
}

pub(crate) fn texture_desc(src: &ID3D11Texture2D) -> D3D11_TEXTURE2D_DESC {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: desc is writable and src is a live texture.
    unsafe { src.GetDesc(&mut desc) };
    desc
}

pub(crate) fn check_texture_budget(
    height: u32,
    pitch: u32,
    limit: usize,
) -> Result<(), CaptureError> {
    if u64::from(height) * u64::from(pitch) > limit as u64 {
        return Err(CaptureError::FrameTooLarge);
    }
    Ok(())
}

pub(crate) fn read_texture(
    (src, mut desc): (&ID3D11Texture2D, D3D11_TEXTURE2D_DESC),
    (device, context): (&ID3D11Device, &ID3D11DeviceContext),
    content: (i32, i32),
    (start, timeout): (Instant, Duration),
    max_texture_bytes: Option<usize>,
) -> Result<(BgraLayout, Vec<u8>), CaptureError> {
    let texture_size = (desc.Width, desc.Height);
    BgraLayout::validate_size(content, texture_size)?;
    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
        || desc.ArraySize != 1
        || desc.MipLevels != 1
        || desc.SampleDesc.Count != 1
    {
        return Err(CaptureError::UnexpectedTexture);
    }
    if let Some(limit) = max_texture_bytes {
        let pitch = desc
            .Width
            .checked_mul(4)
            .ok_or(CaptureError::FrameTooLarge)?;
        check_texture_budget(desc.Height, pitch, limit)?;
    }
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    desc.MiscFlags = 0;
    let mut staging = None;
    // SAFETY: The staging texture has the same format, dimensions and subresources as src.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging)) }
        .map_err(|e| native("Create staging texture", e))?;
    let staging = staging.ok_or(CaptureError::UnexpectedTexture)?;
    remaining(start, timeout)?;
    // SAFETY: Both textures belong to this device and have matching layouts. The worker exclusively uses its immediate context.
    unsafe {
        context.CopyResource(&staging, src);
        context.Flush();
    }

    let mapped = loop {
        remaining(start, timeout)?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: staging is a CPU-readable texture and mapped is a valid out parameter.
        match unsafe {
            context.Map(
                &staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            )
        } {
            Ok(()) => break mapped,
            Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                thread::sleep(remaining(start, timeout)?.min(Duration::from_millis(1)))
            }
            Err(e) => return Err(native("Map staging texture", e)),
        }
    };
    let _mapping = Mapping {
        context,
        texture: &staging,
    };
    if let Some(limit) = max_texture_bytes {
        check_texture_budget(desc.Height, mapped.RowPitch, limit)?;
    }
    let layout = BgraLayout::new(content, texture_size, mapped.RowPitch)?;
    let base = mapped.pData.cast::<u8>();
    if base.is_null() {
        return Err(CaptureError::InvalidFrameBuffer {
            required: layout.required_bytes(),
            actual: 0,
        });
    }
    let rgb = layout.copy_rgb(|offset| {
        // SAFETY: While mapped, each validated row lies within the D3D texture.
        // Only valid pixel bytes are borrowed, excluding padding and the undefined area outside ContentSize.
        unsafe { slice::from_raw_parts(base.add(offset), layout.row_bytes) }
    })?;
    remaining(start, timeout)?;
    Ok((layout, rgb))
}

struct Mapping<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
}

impl Drop for Mapping<'_> {
    fn drop(&mut self) {
        // SAFETY: Created only after a successful Map of subresource 0 on this context.
        unsafe { self.context.Unmap(self.texture, 0) };
    }
}

fn native(operation: &'static str, error: windows::core::Error) -> CaptureError {
    let code = error.code();
    if code == E_ACCESSDENIED {
        CaptureError::PermissionDenied {
            operation,
            code: code.0,
        }
    } else {
        CaptureError::Native {
            operation,
            code: code.0,
        }
    }
}
