use std::{ptr::NonNull, sync::mpsc, time::Instant};

use block2::RcBlock;
use objc2::{AnyThread, MainThreadMarker, rc::autoreleasepool};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDisplayPixelsHigh, CGDisplayPixelsWide,
    CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGMainDisplayID, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
    SCStreamErrorCode, SCStreamErrorDomain,
};

use crate::{
    CaptureCapabilities, CaptureError, CaptureRequest, CapturedFrame, CursorPolicy, PackedSdrColor,
    PackedSdrLayout, Platform, encode_packed_sdr, native, pixels, remaining,
};

pub(super) fn capabilities() -> Result<CaptureCapabilities, CaptureError> {
    if !objc2::available!(macos = 14.0) {
        return Err(CaptureError::CaptureUnavailable(
            "ScreenCaptureKit one-shot capture requires macOS 14 or later",
        ));
    }
    Ok(CaptureCapabilities {
        platform: Platform::MacOs,
        primary_monitor: true,
        portal_managed: false,
        cursor_include: true,
        cursor_exclude: true,
    })
}

pub(super) fn capture(
    request: CaptureRequest,
    deadline: Instant,
) -> Result<CapturedFrame, CaptureError> {
    capabilities()?.validate(request)?;
    if MainThreadMarker::new().is_some() {
        return Err(CaptureError::CaptureUnavailable(
            "ScreenCaptureKit capture must run on a blocking worker",
        ));
    }
    autoreleasepool(|_| {
        remaining(deadline)?;
        let (send, receive) = mpsc::channel();
        let display_id = CGMainDisplayID();
        if display_id == 0 {
            return Err(CaptureError::PrimaryMonitorUnavailable);
        }
        let content_callback = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                autoreleasepool(|_| {
                    // SAFETY: ScreenCaptureKit supplies live, nullable objects for
                    // this invocation. They never leave the callback as borrows.
                    let result = unsafe { content.as_ref() }
                        .ok_or_else(|| cocoa_error("enumerate shareable content", error))
                        .and_then(|content| {
                            request_image(
                                content,
                                display_id,
                                request.cursor,
                                deadline,
                                send.clone(),
                            )
                        });
                    if let Err(error) = result {
                        let _ = send.send(Err(error));
                    }
                });
            },
        );
        // SAFETY: macOS >= 14, and the framework copies the completion block.
        // This is the first capture API call and may trigger the system prompt.
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&content_callback) };
        let image = receive
            .recv_timeout(remaining(deadline)?)
            .map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => CaptureError::Timeout,
                mpsc::RecvTimeoutError::Disconnected => CaptureError::FrameUnavailable,
            })??;
        image_to_png(&image)
    })
}

fn request_image(
    content: &SCShareableContent,
    display_id: u32,
    cursor: CursorPolicy,
    deadline: Instant,
    send: mpsc::Sender<Result<CFRetained<CGImage>, CaptureError>>,
) -> Result<(), CaptureError> {
    // SAFETY: `content` is live for the enclosing ScreenCaptureKit callback.
    let displays = unsafe { content.displays() };
    let display = (0..displays.count())
        .map(|index| displays.objectAtIndex(index))
        .find(|display| unsafe { display.displayID() } == display_id)
        .ok_or(CaptureError::PrimaryMonitorUnavailable)?;
    let width = CGDisplayPixelsWide(display_id);
    let height = CGDisplayPixelsHigh(display_id);
    let w = u32::try_from(width).map_err(|_| CaptureError::FrameTooLarge)?;
    let h = u32::try_from(height).map_err(|_| CaptureError::FrameTooLarge)?;
    pixels::pixel_count(w, h)?;
    remaining(deadline)?;

    let completion = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let result = NonNull::new(image)
            // SAFETY: ScreenCaptureKit passes a live CGImage.
            .map(|image| unsafe { CFRetained::retain(image) })
            .ok_or_else(|| cocoa_error("capture ScreenCaptureKit image", error));
        let _ = send.send(result);
    });
    // SAFETY: macOS >= 14. The objects are live throughout the call and
    // ScreenCaptureKit copies the block for asynchronous delivery.
    unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::new(),
        );
        let config = SCStreamConfiguration::new();
        config.setWidth(width);
        config.setHeight(height);
        match cursor {
            CursorPolicy::SystemDefault => {}
            CursorPolicy::Include => config.setShowsCursor(true),
            CursorPolicy::Exclude => config.setShowsCursor(false),
        }
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&completion),
        );
    }
    Ok(())
}

fn cocoa_error(operation: &'static str, error: *mut NSError) -> CaptureError {
    // SAFETY: Used only while inside the native callback passing this pointer.
    let Some(error) = (unsafe { error.as_ref() }) else {
        return CaptureError::FrameUnavailable;
    };
    let domain = error.domain();
    let code = error.code();
    // SAFETY: ScreenCaptureKit's error-domain constant is valid on macOS 14+.
    if &*domain == unsafe { SCStreamErrorDomain }
        && [
            SCStreamErrorCode::UserDeclined.0,
            SCStreamErrorCode::MissingEntitlements.0,
        ]
        .contains(&code)
    {
        return CaptureError::PermissionDenied { operation };
    }
    native(operation, format_args!("{domain} {code}"))
}

fn image_to_png(image: &CGImage) -> Result<CapturedFrame, CaptureError> {
    let width =
        u32::try_from(CGImage::width(Some(image))).map_err(|_| CaptureError::FrameTooLarge)?;
    let height =
        u32::try_from(CGImage::height(Some(image))).map_err(|_| CaptureError::FrameTooLarge)?;
    let count = pixels::pixel_count(width, height)?;
    let stride = width as usize * 4;
    let mut bitmap = pixels::buffer(count * 4)?;
    bitmap.resize(count * 4, 0);
    // SAFETY: CoreGraphics exports the process-lifetime sRGB color-space name.
    let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .ok_or(CaptureError::FrameUnavailable)?;
    let flags = CGImageByteOrderInfo::Order32Big.0 | CGImageAlphaInfo::NoneSkipLast.0;
    // SAFETY: `bitmap` provides width * height * 4 writable bytes with no
    // overlapping access until after the context has been released.
    let context = unsafe {
        CGBitmapContextCreate(
            bitmap.as_mut_ptr().cast(),
            width as usize,
            height as usize,
            8,
            stride,
            Some(&color_space),
            flags,
        )
    }
    .ok_or(CaptureError::FrameUnavailable)?;
    CGContext::draw_image(
        Some(&context),
        CGRect::new(
            CGPoint::ZERO,
            CGSize::new(f64::from(width), f64::from(height)),
        ),
        Some(image),
    );
    CGContext::flush(Some(&context));
    drop(context);
    encode_packed_sdr(
        width,
        height,
        stride,
        PackedSdrLayout::Rgbx,
        PackedSdrColor::Srgb,
        &bitmap,
    )
}
