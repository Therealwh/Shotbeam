use crate::windows_backend::capture_with_frame_timeout;
use crate::{CaptureError, CaptureRequest, CursorPolicy, Platform, capabilities, capture};
use std::{cell::Cell, io::Cursor, mem::size_of, thread, time::Duration};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetMonitorInfoW,
    InvalidateRect, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, PAINTSTRUCT,
    UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW,
    SW_SHOWNOACTIVATE, ShowWindow, UnregisterClassW, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

const CLASS: PCWSTR = w!("ShotbeamCaptureSyntheticScene");
const COLORS: [[u8; 3]; 3] = [[219, 31, 59], [29, 183, 111], [41, 79, 229]];
thread_local! {
    static ANIMATE: Cell<bool> = const { Cell::new(false) };
}

/// Run explicitly on an unlocked, SDR Windows desktop. The fixture covers the
/// primary display with a synthetic scene. The image stays in process memory.
#[test]
#[ignore = "requires an interactive SDR Windows desktop and displays a temporary test pattern"]
fn native_primary_monitor_capture_recovers_after_timeout() {
    let report = capabilities().expect("query WGC capabilities");
    assert_eq!(report.platform, Platform::Windows);
    assert!(report.primary_monitor, "WGC monitor capture is required");
    let request = CaptureRequest {
        cursor: if report.cursor_control {
            CursorPolicy::Exclude
        } else {
            CursorPolicy::SystemDefault
        },
        ..CaptureRequest::default()
    };
    let scene = Scene::show();
    assert_scene(&scene, request.clone());
    assert!(matches!(
        capture_with_frame_timeout(request.clone()),
        Err(CaptureError::Timeout)
    ));
    assert_scene(&scene, request);
}

#[test]
#[ignore = "requires an interactive single-monitor SDR Windows desktop and displays a temporary test pattern"]
fn native_wgc_named_and_all_monitors_on_single_display() {
    use crate::{CaptureSource, enumerate_monitors};

    let monitors = enumerate_monitors().expect("enumerate monitors");
    assert_eq!(monitors.len(), 1, "fixture covers only the primary display");
    let monitor = &monitors[0];
    assert!(monitor.is_primary);
    let cursor = if capabilities()
        .expect("query WGC capabilities")
        .cursor_control
    {
        CursorPolicy::Exclude
    } else {
        CursorPolicy::SystemDefault
    };
    let scene = Scene::show();
    for source in [
        CaptureSource::Monitor(monitor.id.clone()),
        CaptureSource::AllMonitors,
    ] {
        check_scene(
            &scene,
            capture(CaptureRequest {
                source,
                cursor,
                ..CaptureRequest::default()
            })
            .expect("capture the synthetic display"),
        );
    }
}

#[test]
#[ignore = "requires an interactive SDR Windows desktop and displays a temporary test pattern"]
fn native_desktop_duplication_captures_exact_synthetic_colors() {
    use crate::{CaptureSource, capture_desktop_duplication_sdr, enumerate_monitors};

    let monitor = enumerate_monitors()
        .expect("enumerate monitors")
        .into_iter()
        .find(|monitor| monitor.is_primary)
        .expect("primary monitor");
    let scene = Scene::show();
    for source in [
        CaptureSource::PrimaryMonitor,
        CaptureSource::Monitor(monitor.id),
    ] {
        let result = thread::scope(|scope| {
            let worker = scope.spawn(move || {
                capture_desktop_duplication_sdr(CaptureRequest {
                    source,
                    ..CaptureRequest::default()
                })
            });
            while !worker.is_finished() {
                scene.present_update();
                thread::sleep(Duration::from_millis(16));
            }
            worker.join().expect("capture caller completed")
        });
        check_scene(
            &scene,
            result.unwrap_or_else(|error| panic!("DXGI capture: {error}")),
        );
    }
}

#[test]
#[ignore = "requires an interactive SDR Windows desktop and displays a temporary test pattern"]
fn measure_primary_monitor_capture() {
    use std::time::Instant;

    let report = capabilities().expect("query WGC capabilities");
    assert!(report.primary_monitor);
    let request = CaptureRequest {
        cursor: if report.cursor_control {
            CursorPolicy::Exclude
        } else {
            CursorPolicy::SystemDefault
        },
        ..CaptureRequest::default()
    };
    let scene = Scene::show();
    let cold = assert_scene(&scene, request.clone());
    let mut warm: Vec<_> = (0..20)
        .map(|_| assert_scene(&scene, request.clone()))
        .collect();
    warm.sort_unstable();
    println!(
        "WGC to PNG, 20 warm samples: cold={} ms, median={} ms, p95={} ms, max={} ms",
        cold,
        (warm[9] + warm[10]) / 2,
        warm[18],
        warm[19]
    );

    fn assert_scene(scene: &Scene, request: CaptureRequest) -> u128 {
        let start = Instant::now();
        let frame = capture(request).expect("native capture");
        let elapsed = start.elapsed().as_millis();
        check_scene(scene, frame);
        elapsed
    }
}

fn assert_scene(scene: &Scene, request: CaptureRequest) {
    let frame = capture(request).unwrap_or_else(|error| panic!("native capture: {error}"));
    check_scene(scene, frame);
}

fn check_scene(scene: &Scene, frame: crate::CapturedFrame) {
    let width = (scene.rect.right - scene.rect.left) as u32;
    let height = (scene.rect.bottom - scene.rect.top) as u32;
    assert_eq!((frame.width, frame.height), (width, height));
    let source = frame
        .source_bounds
        .expect("physical bounds match the unmodified scene");
    assert_eq!(
        (source.left, source.top, source.right, source.bottom),
        (
            scene.rect.left,
            scene.rect.top,
            scene.rect.right,
            scene.rect.bottom
        )
    );

    let mut decoder = png::Decoder::new(Cursor::new(frame.png));
    decoder.set_limits(png::Limits {
        bytes: 128 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().expect("read PNG header");
    assert!(reader.info().srgb.is_some());
    let mut decoded = vec![0; reader.output_buffer_size().expect("PNG buffer size")];
    let output = reader
        .next_frame(&mut decoded)
        .expect("decode PNG in memory");
    assert_eq!((output.width, output.height), (width, height));
    assert_eq!(output.color_type, png::ColorType::Rgb);
    assert_eq!(output.bit_depth, png::BitDepth::Eight);
    for (i, color) in COLORS.iter().enumerate() {
        // Report only the index on failure, never unexpected desktop pixels.
        let index = (height as usize / 2 * width as usize + (2 * i + 1) * width as usize / 6) * 3;
        assert!(
            decoded[index..index + 3] == *color,
            "synthetic stripe {i} did not match"
        );
    }
}

struct Scene {
    window: Option<HWND>,
    class: Option<HINSTANCE>,
    dpi: DPI_AWARENESS_CONTEXT,
    rect: RECT,
}

impl Scene {
    fn present_update(&self) {
        ANIMATE.with(|state| state.set(!state.get()));
        let window = self.window.expect("the scene owns a window");
        let corner = RECT {
            left: 0,
            top: 0,
            right: 32,
            bottom: 32,
        };
        // SAFETY: This test thread owns the window and the rectangle is live.
        unsafe {
            assert!(InvalidateRect(Some(window), Some(&corner), false).as_bool());
            assert!(
                UpdateWindow(window).as_bool(),
                "repaint the synthetic corner"
            );
            DwmFlush().expect("present the synthetic scene update");
        }
    }

    fn show() -> Self {
        // SAFETY: All Win32 window operations run and are cleaned up on this test thread.
        unsafe {
            let dpi = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            assert!(!dpi.is_invalid(), "set physical pixels for the test scene");
            let mut scene = Self {
                window: None,
                class: None,
                dpi,
                rect: RECT::default(),
            };
            let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            assert!(GetMonitorInfoW(monitor, &mut info).as_bool());
            scene.rect = info.rcMonitor;
            let instance = HINSTANCE(GetModuleHandleW(None).expect("test module handle").0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(paint),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            scene.class = Some(instance);
            let window = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                CLASS,
                w!("Shotbeam synthetic capture test"),
                WS_POPUP,
                scene.rect.left,
                scene.rect.top,
                scene.rect.right - scene.rect.left,
                scene.rect.bottom - scene.rect.top,
                None,
                None,
                Some(instance),
                None,
            )
            .expect("create synthetic scene");
            scene.window = Some(window);
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            assert!(UpdateWindow(window).as_bool(), "paint the test scene");
            DwmFlush().expect("present the synthetic scene");
            scene
        }
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        // SAFETY: The handles and DPI context belong to this test thread.
        unsafe {
            if let Some(window) = self.window {
                let _ = DestroyWindow(window);
            }
            if let Some(instance) = self.class {
                let _ = UnregisterClassW(CLASS, Some(instance));
            }
            SetThreadDpiAwarenessContext(self.dpi);
        }
    }
}

unsafe extern "system" fn paint(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: The registered window procedure receives these arguments from Win32.
    unsafe {
        if message != WM_PAINT {
            return DefWindowProcW(window, message, wparam, lparam);
        }
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut paint);
        let mut client = RECT::default();
        if GetClientRect(window, &mut client).is_ok() {
            for (i, [r, g, b]) in COLORS.into_iter().enumerate() {
                let stripe = RECT {
                    left: client.right * i as i32 / 3,
                    right: client.right * (i as i32 + 1) / 3,
                    ..client
                };
                let brush = CreateSolidBrush(COLORREF(u32::from_le_bytes([r, g, b, 0])));
                if !brush.is_invalid() {
                    FillRect(dc, &stripe, brush);
                    let _ = DeleteObject(brush.into());
                }
            }
            if ANIMATE.with(Cell::get) {
                let corner = RECT {
                    left: 0,
                    top: 0,
                    right: 32,
                    bottom: 32,
                };
                let brush = CreateSolidBrush(COLORREF(0));
                if !brush.is_invalid() {
                    FillRect(dc, &corner, brush);
                    let _ = DeleteObject(brush.into());
                }
            }
        }
        let _ = EndPaint(window, &paint);
        LRESULT(0)
    }
}
