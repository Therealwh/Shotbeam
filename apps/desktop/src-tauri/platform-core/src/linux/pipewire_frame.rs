use std::{cell::RefCell, io, os::fd::OwnedFd, rc::Rc, time::Instant};

use pipewire as pw;
use pw::{
    properties::properties,
    spa::{
        self,
        buffer::{
            DataType,
            meta::{
                MetaHeader, MetaHeaderFlags, MetaVideoCrop, MetaVideoTransform,
                MetaVideoTransformValue, Metadata,
            },
        },
        param::{
            ParamType,
            format::{FormatProperties as Format, MediaSubtype, MediaType},
            video::{VideoFormat, VideoInterlaceMode},
        },
        pod::{Object, Pod, PodObject, Property, Value, serialize::PodSerializer},
        utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle, SpaTypes},
    },
    stream::{Stream, StreamFlags, StreamState},
};

use crate::{
    CaptureError, CapturedFrame, PackedSdrColor, PackedSdrLayout, encode_packed_sdr, native,
    pixels, remaining,
};

const COLOR: &str = "PipeWire capture requires supported full-range SDR color";
const FORMAT: &str = "Unsupported PipeWire video format";

pub(super) fn read(
    fd: OwnedFd,
    node_id: u32,
    serial: Option<u64>,
    deadline: Instant,
) -> Result<Frame, CaptureError> {
    remaining(deadline)?;
    pw::init();
    let main_loop =
        pw::main_loop::MainLoopBox::new(None).map_err(|err| native("create PipeWire loop", err))?;
    let loop_ = main_loop.loop_();
    let context = pw::context::ContextBox::new(loop_, None)
        .map_err(|err| native("create PipeWire context", err))?;
    let core = context
        .connect_fd(fd, None)
        .map_err(|err| native("connect to portal PipeWire remote", err))?;

    let result = Rc::new(RefCell::new(None));
    let core_result = Rc::clone(&result);
    let _core_listener = core
        .add_listener_local()
        .error(move |_, _, code, message| {
            let err = if code == -libc::EACCES || code == -libc::EPERM {
                CaptureError::PermissionDenied {
                    operation: "read the portal PipeWire stream",
                }
            } else {
                native(
                    "read the portal PipeWire stream",
                    format_args!("{message} ({code})"),
                )
            };
            core_result.borrow_mut().get_or_insert(Err(err));
        })
        .register();

    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
        "node.dont-fallback" => "true",
        "node.dont-move" => "true",
    };
    if let Some(serial) = serial {
        props.insert(*pw::keys::TARGET_OBJECT, serial.to_string());
    }
    let stream = pw::stream::StreamBox::new(&core, "Shotbeam ScreenCast", props)
        .map_err(|err| native("create PipeWire stream", err))?;
    let _listener = stream
        .add_local_listener_with_user_data(StreamData {
            format: None,
            result: Rc::clone(&result),
        })
        .state_changed(|_, data, old, new| {
            let err = match new {
                StreamState::Error(message) => native("read the portal PipeWire stream", message),
                StreamState::Unconnected if old != StreamState::Unconnected => {
                    CaptureError::FrameUnavailable
                }
                _ => return,
            };
            data.result.borrow_mut().get_or_insert(Err(err));
        })
        .param_changed(|stream, data, id, param| {
            if id != ParamType::Format.as_raw() || data.result.borrow().is_some() {
                return;
            }
            data.format = None;
            if let Some(param) = param {
                match FrameFormat::parse(param).and_then(|format| {
                    set_buffer_params(stream)?;
                    Ok(format)
                }) {
                    Ok(format) => data.format = Some(format),
                    Err(err) => {
                        data.result.borrow_mut().get_or_insert(Err(err));
                    }
                }
            }
        })
        .process(move |stream, data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            // Buffer::drop queues the buffer again on every path, including errors.
            if data.result.borrow().is_some() || Instant::now() >= deadline {
                return;
            }
            if let Some(format) = data.format {
                match read_buffer(&mut buffer, format) {
                    Ok(None) => {} // Empty, gap, or corrupted buffers are not frames.
                    Ok(Some(frame)) => {
                        data.result.borrow_mut().get_or_insert(Ok(frame));
                    }
                    Err(err) => {
                        data.result.borrow_mut().get_or_insert(Err(err));
                    }
                }
            }
        })
        .register()
        .map_err(|err| native("listen to PipeWire stream", err))?;

    let offer = format_offer()?;
    remaining(deadline)?;
    stream
        .connect(
            Direction::Input,
            // The portal's object serial avoids linking to a recycled node ID.
            serial.is_none().then_some(node_id),
            StreamFlags::AUTOCONNECT
                | StreamFlags::MAP_BUFFERS
                | StreamFlags::DONT_RECONNECT
                | StreamFlags::NO_CONVERT,
            &mut [as_pod(&offer)?],
        )
        .map_err(|err| native("connect PipeWire stream to selected source", err))?;

    // The loop has no worker to join. Dropping the listener, stream, core and
    // context stops capture and closes the remote FD before returning.
    loop {
        let budget = remaining(deadline)?;
        if let Some(result) = result.borrow_mut().take() {
            return result;
        }
        // iterate() converts the timeout to signed milliseconds.
        let timeout = budget.min(std::time::Duration::from_millis(i32::MAX as u64));
        let status = loop_.iterate(pw::loop_::Timeout::Finite(timeout));
        if status < 0 && status != -libc::EINTR {
            return Err(native(
                "dispatch PipeWire events",
                io::Error::from_raw_os_error(-status),
            ));
        }
    }
}

struct StreamData {
    format: Option<FrameFormat>,
    result: Rc<RefCell<Option<Result<Frame, CaptureError>>>>,
}

fn format_offer() -> Result<Vec<u8>, CaptureError> {
    let object = spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(Format::MediaType, Id, MediaType::Video),
        spa::pod::property!(Format::MediaSubtype, Id, MediaSubtype::Raw),
        spa::pod::property!(
            Format::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::RGBx,
            VideoFormat::BGRA,
            VideoFormat::RGBA,
            VideoFormat::BGR,
            VideoFormat::RGB
        ),
        spa::pod::property!(
            Format::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: 1920,
                height: 1080
            },
            Rectangle {
                width: 1,
                height: 1
            },
            Rectangle {
                width: 16384,
                height: 16384
            }
        ),
        spa::pod::property!(
            Format::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 30, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction {
                num: 1000,
                denom: 1
            }
        ),
    );
    serialize(object)
}

fn set_buffer_params(stream: &Stream) -> Result<(), CaptureError> {
    use spa::sys::*;
    let memory = (1 << DataType::MemPtr.as_raw()) | (1 << DataType::MemFd.as_raw());
    let buffers = serialize(spa::pod::object!(
        SpaTypes::ObjectParamBuffers,
        ParamType::Buffers,
        Property::new(SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
        Property::new(
            SPA_PARAM_BUFFERS_dataType,
            Value::Choice(spa::pod::ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Flags {
                    default: memory,
                    flags: vec![memory]
                }
            ),))
        ),
    ))?;
    let header = meta_param::<MetaHeader>()?;
    let crop = meta_param::<MetaVideoCrop>()?;
    let transform = meta_param::<MetaVideoTransform>()?;
    stream
        .update_params(&mut [
            as_pod(&buffers)?,
            as_pod(&header)?,
            as_pod(&crop)?,
            as_pod(&transform)?,
        ])
        .map_err(|err| native("negotiate PipeWire buffers", err))
}

fn meta_param<T: Metadata>() -> Result<Vec<u8>, CaptureError> {
    serialize(spa::pod::object!(
        SpaTypes::ObjectParamMeta,
        ParamType::Meta,
        Property::new(spa::sys::SPA_PARAM_META_type, Value::Id(Id(T::META_TYPE))),
        Property::new(
            spa::sys::SPA_PARAM_META_size,
            Value::Int(size_of::<T>() as i32)
        ),
    ))
}

fn serialize(object: Object) -> Result<Vec<u8>, CaptureError> {
    PodSerializer::serialize(io::Cursor::new(Vec::new()), &Value::Object(object))
        .map(|(cursor, _)| cursor.into_inner())
        .map_err(|err| native("build PipeWire parameters", err))
}

fn as_pod(bytes: &[u8]) -> Result<&Pod, CaptureError> {
    Pod::from_bytes(bytes).ok_or_else(|| native("build PipeWire parameters", "invalid POD"))
}

#[derive(Clone, Copy)]
struct FrameFormat {
    size: Rectangle,
    layout: PackedSdrLayout,
    color: PackedSdrColor,
    bytes_per_pixel: usize,
}

impl FrameFormat {
    fn parse(param: &Pod) -> Result<Self, CaptureError> {
        let unsupported = || CaptureError::UnsupportedImage(FORMAT);
        let object = param.as_object().map_err(|_| unsupported())?;
        if object.type_() != SpaTypes::ObjectParamFormat
            || object.id().0 != ParamType::Format.as_raw()
            || id_property(object, Format::MediaType)? != Some(MediaType::Video.as_raw())
            || id_property(object, Format::MediaSubtype)? != Some(MediaSubtype::Raw.as_raw())
            || property(object, Format::VideoModifier)?.is_some()
            || id_property(object, Format::VideoInterlaceMode)?
                .is_some_and(|mode| mode != VideoInterlaceMode::Progressive.as_raw())
            || id_property(object, Format::VideoMultiviewMode)?.is_some_and(|mode| mode != 0)
            || id_property(object, Format::VideoMultiviewFlags)?.is_some_and(|flags| flags != 0)
        {
            return Err(unsupported());
        }
        if let Some(views) = property(object, Format::VideoViews)?
            && !matches!(views.get_int(), Ok(0 | 1))
        {
            return Err(unsupported());
        }
        if let Some(aspect) = property(object, Format::VideoPixelAspectRatio)? {
            let aspect = aspect.get_fraction().map_err(|_| unsupported())?;
            if aspect.num != aspect.denom || aspect.denom == 0 {
                return Err(unsupported());
            }
        }
        let size = property(object, Format::VideoSize)?
            .ok_or_else(unsupported)?
            .get_rectangle()
            .map_err(|_| unsupported())?;
        pixels::pixel_count(size.width, size.height)?;
        use PackedSdrLayout::*;
        let (layout, bytes_per_pixel) =
            match id_property(object, Format::VideoFormat)?.map(VideoFormat::from_raw) {
                Some(VideoFormat::RGB) => (Rgb, 3),
                Some(VideoFormat::BGR) => (Bgr, 3),
                Some(VideoFormat::RGBx) => (Rgbx, 4),
                Some(VideoFormat::BGRx) => (Bgrx, 4),
                Some(VideoFormat::RGBA) => (Rgba, 4),
                Some(VideoFormat::BGRA) => (Bgra, 4),
                _ => return Err(unsupported()),
            };
        let color = parse_color(object)?;
        Ok(Self {
            size,
            layout,
            color,
            bytes_per_pixel,
        })
    }
}

fn property(object: &PodObject, key: Format) -> Result<Option<&Pod>, CaptureError> {
    let mut matches = object.props().filter(|prop| prop.key().0 == key.as_raw());
    let value = matches.next().map(|prop| prop.value());
    if matches.next().is_some() {
        return Err(CaptureError::UnsupportedImage(FORMAT));
    }
    value.map(|value| fixed_value(object, value)).transpose()
}

fn fixed_value<'a>(object: &'a PodObject, value: &'a Pod) -> Result<&'a Pod, CaptureError> {
    if !value.is_choice() {
        return Ok(value);
    }
    // SPA may retain a choice wrapper after fixation. Only Choice(None) has
    // a single effective value. Read the child POD from the enclosing object
    // so its alignment padding is also covered by the slice.
    let invalid = || CaptureError::UnsupportedImage(FORMAT);
    let bytes = value.as_bytes();
    const HEADER: usize = size_of::<spa::sys::spa_pod>();
    const CHILD: usize = HEADER + 2 * size_of::<u32>();
    let read_u32 = |offset| {
        bytes
            .get(offset..offset + 4)
            .and_then(|field| field.try_into().ok())
            .map(u32::from_ne_bytes)
            .ok_or_else(invalid)
    };
    if read_u32(HEADER)? != spa::sys::SPA_CHOICE_None {
        return Err(invalid());
    }
    let size = read_u32(CHILD)? as usize;
    if size == 0 || size > bytes.len().saturating_sub(CHILD + HEADER) {
        return Err(invalid());
    }
    let object_bytes = object.as_pod().as_bytes();
    let child = bytes.as_ptr() as usize - object_bytes.as_ptr() as usize + CHILD;
    let padded_size = (HEADER + size).next_multiple_of(8);
    Pod::from_bytes(
        object_bytes
            .get(child..child + padded_size)
            .ok_or_else(invalid)?,
    )
    .ok_or_else(invalid)
}

fn id_property(object: &PodObject, key: Format) -> Result<Option<u32>, CaptureError> {
    property(object, key)?
        .map(|pod| {
            pod.get_id()
                .map(|id| id.0)
                .map_err(|_| CaptureError::UnsupportedImage(FORMAT))
        })
        .transpose()
}

fn parse_color(object: &PodObject) -> Result<PackedSdrColor, CaptureError> {
    use spa::sys::*;
    // Untagged desktop SDR follows the sRGB policy for packed RGB. Accept
    // explicitly tagged gamma 2.2 only with matching BT.709 primaries.
    for (key, unknown, expected) in [
        (
            Format::VideoColorRange,
            SPA_VIDEO_COLOR_RANGE_UNKNOWN,
            SPA_VIDEO_COLOR_RANGE_0_255,
        ),
        (
            Format::VideoColorMatrix,
            SPA_VIDEO_COLOR_MATRIX_UNKNOWN,
            SPA_VIDEO_COLOR_MATRIX_RGB,
        ),
    ] {
        if id_property(object, key)?.is_some_and(|value| value != unknown && value != expected) {
            return Err(CaptureError::UnsupportedImage(COLOR));
        }
    }
    let primaries = id_property(object, Format::VideoColorPrimaries)?;
    if primaries.is_some_and(|value| {
        value != SPA_VIDEO_COLOR_PRIMARIES_UNKNOWN && value != SPA_VIDEO_COLOR_PRIMARIES_BT709
    }) {
        return Err(CaptureError::UnsupportedImage(COLOR));
    }
    match id_property(object, Format::VideoTransferFunction)? {
        None | Some(SPA_VIDEO_TRANSFER_UNKNOWN | SPA_VIDEO_TRANSFER_SRGB) => {
            Ok(PackedSdrColor::Srgb)
        }
        Some(SPA_VIDEO_TRANSFER_GAMMA22) if primaries == Some(SPA_VIDEO_COLOR_PRIMARIES_BT709) => {
            Ok(PackedSdrColor::Gamma22)
        }
        _ => Err(CaptureError::UnsupportedImage(COLOR)),
    }
}

fn read_buffer(
    buffer: &mut pw::buffer::Buffer<'_>,
    format: FrameFormat,
) -> Result<Option<Frame>, CaptureError> {
    if buffer.find_meta::<MetaHeader>().is_some_and(|header| {
        header.flags().intersects(
            MetaHeaderFlags::CORRUPTED
                | MetaHeaderFlags::GAP
                | MetaHeaderFlags::HEADER
                | MetaHeaderFlags::DELTA_UNIT,
        )
    }) {
        return Ok(None);
    }
    let [plane] = buffer.datas_mut() else {
        return Err(CaptureError::UnsupportedImage(
            "PipeWire capture requires one CPU-readable plane",
        ));
    };
    if !matches!(plane.type_(), DataType::MemPtr | DataType::MemFd) {
        return Err(CaptureError::UnsupportedImage(
            "PipeWire capture requires CPU-readable memory",
        ));
    }
    if plane.as_raw().chunk.is_null() || plane.as_raw().maxsize as usize > isize::MAX as usize {
        return Err(CaptureError::FrameUnavailable);
    }
    let chunk = plane.chunk();
    // Includes CORRUPTED, EMPTY, and flags whose interpretation is unknown.
    if chunk.size() == 0 || !chunk.flags().is_empty() {
        return Ok(None);
    }
    let offset = chunk.offset() as usize;
    let size = chunk.size() as usize;
    let stride = usize::try_from(chunk.stride()).map_err(|_| CaptureError::FrameUnavailable)?;

    if buffer
        .find_meta::<MetaVideoTransform>()
        .is_some_and(|meta| meta.transform() != MetaVideoTransformValue::NONE)
    {
        return Err(CaptureError::UnsupportedImage(
            "PipeWire capture does not support rotated or reflected frames",
        ));
    }
    let crop = buffer.find_meta::<MetaVideoCrop>().map(|meta| {
        let region = meta.meta_region();
        let position = region.position();
        (position.x, position.y, region.size())
    });
    let [plane] = buffer.datas_mut() else {
        return Err(CaptureError::FrameUnavailable);
    };
    let mapped = plane.data().ok_or(CaptureError::FrameUnavailable)?;
    copy_frame(mapped, offset, size, stride, format, crop).map(Some)
}

fn copy_frame(
    mapped: &[u8],
    offset: usize,
    size: usize,
    stride: usize,
    format: FrameFormat,
    crop: Option<(i32, i32, Rectangle)>,
) -> Result<Frame, CaptureError> {
    let unavailable = CaptureError::FrameUnavailable;
    let end = offset
        .checked_add(size)
        .ok_or(CaptureError::FrameUnavailable)?;
    // Reject chunks that wrap around the backing storage instead of silently
    // applying SPA's modulo-offset/clamping convention to a video frame.
    let data = mapped
        .get(offset..end)
        .ok_or(CaptureError::FrameUnavailable)?;
    let row_bytes = format.size.width as usize * format.bytes_per_pixel;
    if stride < row_bytes {
        return Err(unavailable);
    }
    let required = stride
        .checked_mul(format.size.height as usize - 1)
        .and_then(|last_row| last_row.checked_add(row_bytes))
        .ok_or(CaptureError::FrameTooLarge)?;
    if required > data.len() {
        return Err(unavailable);
    }

    let (x, y, size) = match crop {
        // An allocated but unset SPA region has both dimensions zero.
        None
        | Some((
            0,
            0,
            Rectangle {
                width: 0,
                height: 0,
            },
        )) => (0, 0, format.size),
        Some((x, y, size)) => {
            let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
                return Err(unavailable);
            };
            if size.width == 0
                || size.height == 0
                || x.checked_add(size.width)
                    .is_none_or(|right| right > format.size.width)
                || y.checked_add(size.height)
                    .is_none_or(|bottom| bottom > format.size.height)
            {
                return Err(unavailable);
            }
            (x, y, size)
        }
    };
    let row_bytes = size.width as usize * format.bytes_per_pixel;
    let count = pixels::pixel_count(size.width, size.height)?;
    let mut bytes = pixels::buffer(count * format.bytes_per_pixel)?;
    let x = x as usize * format.bytes_per_pixel;
    for row in y as usize..y as usize + size.height as usize {
        // The bounds and full-frame extent above cover every cropped row.
        let start = row * stride + x;
        bytes.extend_from_slice(&data[start..start + row_bytes]);
    }
    Ok(Frame {
        size,
        layout: format.layout,
        color: format.color,
        stride: row_bytes,
        bytes,
    })
}

pub(super) struct Frame {
    size: Rectangle,
    layout: PackedSdrLayout,
    color: PackedSdrColor,
    stride: usize,
    bytes: Vec<u8>,
}

impl Frame {
    pub(super) fn encode(self) -> Result<CapturedFrame, CaptureError> {
        encode_packed_sdr(
            self.size.width,
            self.size.height,
            self.stride,
            self.layout,
            self.color,
            &self.bytes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spa::sys::*;

    const SIZE: Rectangle = Rectangle {
        width: 2,
        height: 2,
    };

    fn format() -> Object {
        spa::pod::object!(
            SpaTypes::ObjectParamFormat,
            ParamType::Format,
            spa::pod::property!(Format::MediaType, Id, MediaType::Video),
            spa::pod::property!(Format::MediaSubtype, Id, MediaSubtype::Raw),
            spa::pod::property!(Format::VideoFormat, Id, VideoFormat::RGB),
            spa::pod::property!(Format::VideoSize, Rectangle, SIZE),
        )
    }

    fn parse(object: Object) -> Result<FrameFormat, CaptureError> {
        FrameFormat::parse(as_pod(&serialize(object)?)?)
    }

    #[test]
    fn accepts_untagged_and_explicit_srgb_but_rejects_conflicting_or_malformed_color() {
        assert_eq!(parse(format()).unwrap().layout, PackedSdrLayout::Rgb);
        let mut tagged = format();
        tagged.properties.extend([
            Property::new(
                Format::VideoColorRange.as_raw(),
                Value::Id(Id(SPA_VIDEO_COLOR_RANGE_0_255)),
            ),
            Property::new(
                Format::VideoColorMatrix.as_raw(),
                Value::Id(Id(SPA_VIDEO_COLOR_MATRIX_RGB)),
            ),
            Property::new(
                Format::VideoColorPrimaries.as_raw(),
                Value::Id(Id(SPA_VIDEO_COLOR_PRIMARIES_BT709)),
            ),
            Property::new(
                Format::VideoTransferFunction.as_raw(),
                Value::Id(Id(SPA_VIDEO_TRANSFER_SRGB)),
            ),
        ]);
        assert!(parse(tagged.clone()).is_ok());
        for (key, value) in [
            (
                Format::VideoColorRange,
                Value::Id(Id(SPA_VIDEO_COLOR_RANGE_16_235)),
            ),
            (
                Format::VideoColorMatrix,
                Value::Id(Id(SPA_VIDEO_COLOR_MATRIX_BT709)),
            ),
            (
                Format::VideoColorPrimaries,
                Value::Id(Id(SPA_VIDEO_COLOR_PRIMARIES_BT470M)),
            ),
            (
                Format::VideoTransferFunction,
                Value::Id(Id(SPA_VIDEO_TRANSFER_GAMMA10)),
            ),
            (Format::VideoTransferFunction, Value::Id(Id(u32::MAX))),
            (Format::VideoTransferFunction, Value::Int(0)),
        ] {
            let mut bad = tagged.clone();
            bad.properties
                .iter_mut()
                .find(|property| property.key == key.as_raw())
                .unwrap()
                .value = value;
            assert!(matches!(parse(bad), Err(CaptureError::UnsupportedImage(_))));
        }
    }

    #[test]
    fn accepts_gamma22_with_bt709_primaries() {
        let mut tagged = format();
        tagged.properties.push(Property::new(
            Format::VideoTransferFunction.as_raw(),
            Value::Id(Id(SPA_VIDEO_TRANSFER_GAMMA22)),
        ));
        assert!(matches!(
            parse(tagged.clone()),
            Err(CaptureError::UnsupportedImage(_))
        ));
        tagged.properties.push(Property::new(
            Format::VideoColorPrimaries.as_raw(),
            Value::Id(Id(SPA_VIDEO_COLOR_PRIMARIES_BT709)),
        ));
        assert_eq!(parse(tagged).unwrap().color, PackedSdrColor::Gamma22);
    }

    #[test]
    fn accepts_fixated_choices_and_rejects_unfixed_format_and_modifiers() {
        let mut object = format();
        object.properties[2].value = Value::Choice(spa::pod::ChoiceValue::Id(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::None(Id(VideoFormat::BGRx.as_raw())),
        )));
        assert_eq!(parse(object.clone()).unwrap().layout, PackedSdrLayout::Bgrx);
        object.properties[2] = spa::pod::property!(
            Format::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::RGB,
            VideoFormat::RGB,
            VideoFormat::BGR
        );
        assert!(parse(object).is_err());
        let mut object = format();
        object.properties.push(Property::new(
            Format::VideoModifier.as_raw(),
            Value::Long(0),
        ));
        assert!(parse(object).is_err());
    }

    #[test]
    fn copies_only_validated_cropped_pixels_and_rejects_bad_extents() {
        let format = parse(format()).unwrap();
        let mapped = [0, 0, 1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12];
        let crop = Some((
            1,
            0,
            Rectangle {
                width: 1,
                height: 2,
            },
        ));
        let frame = copy_frame(&mapped, 2, 14, 8, format, crop).unwrap();
        assert_eq!(frame.bytes, [4, 5, 6, 10, 11, 12]);
        let frame = frame.encode().unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.source_bounds),
            (1, 2, None)
        );
        assert!(copy_frame(&mapped, 2, 13, 8, format, crop).is_err());
        assert!(copy_frame(&mapped, 2, 15, 8, format, crop).is_err());
        assert!(copy_frame(&mapped, usize::MAX, 2, 8, format, crop).is_err());
        assert!(copy_frame(&mapped, 2, 14, 5, format, crop).is_err());
        assert!(copy_frame(&mapped, 2, 14, 8, format, Some((-1, 0, SIZE))).is_err());
        assert!(copy_frame(&mapped, 2, 14, 8, format, Some((1, 0, SIZE))).is_err());
    }
}
