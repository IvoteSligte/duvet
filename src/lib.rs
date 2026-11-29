use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use nvenc::bitstream::AsyncBitStream;
use nvenc::sys::enums::{NVencBufferFormat, NVencPicType};
use tracing::{debug, error, info, warn};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
// TODO: rewrite windows_capture so it does not depend on rayon to reduce the number of (unused) dependencies
use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

use downscaler::{DownscaleOutput, Downscaler};
use encoder::Encoder;
use util::{FrameRateLimiter, SyncQueue};

mod downscaler;
mod encoder;
pub mod error;
mod util;

pub use error::{Error, MonitorError};

// TODO: modify windows_capture to use FramePool::CreateFreeStanding

// NOTE: cursor movements also generate frames, should these frames be ignored? since they bloat the FPS
// can also be resolved by disabling the cursor and drawing it manually...

const NUM_BUFFERS: usize = 3;

type Output = Result<(Vec<u8>, bool), Error>;

struct Capture {
    maybe_init: Option<InitCapture>,
}

impl GraphicsCaptureApiHandler for Capture {
    // The type of flags used to get the values from the settings
    type Flags = (SyncQueue<AsyncBitStream>, (u32, u32), u32, u32);

    // The type of error that can be returned from `CaptureControl` and `start`
    // functions.
    type Error = Error;

    // Function that will be called to create a new instance. The flags can be
    // passed from settings.
    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        let (queue, resolution, frame_rate, bitrate) = ctx.flags;
        let init = InitCapture::new(
            ctx.device,
            ctx.device_context,
            queue,
            resolution,
            frame_rate,
            bitrate,
        )?;
        Ok(Self {
            maybe_init: Some(init),
        })
    }

    // Called every time a new frame is available.
    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        self.maybe_init.as_mut().unwrap().on_frame_arrived(frame)
    }

    // Called when the capture item (usually a window) is closed.
    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.maybe_init.take();
        Ok(())
    }
}

struct InitCapture {
    downscaler: Downscaler,
    downscaled: DownscaleOutput,
    encoder: Encoder,
    queue: SyncQueue<AsyncBitStream>,
    frame_rate_limiter: FrameRateLimiter,
    start_instant: Instant,
    prev_instant: Instant,
    frame_index: usize,
}

impl InitCapture {
    pub fn new(
        device: ID3D11Device,
        device_context: ID3D11DeviceContext,
        queue: SyncQueue<AsyncBitStream>,
        resolution: (u32, u32),
        frame_rate: u32,
        bitrate: u32,
    ) -> Result<Self, Error> {
        let encoder = Encoder::new(&device, resolution, frame_rate, bitrate)?;
        let downscaler = Downscaler::new(device, device_context)?;
        Ok(Self {
            encoder,
            downscaled: downscaler.create_output(DXGI_FORMAT_B8G8R8A8_UNORM, resolution)?,
            downscaler,
            queue,
            // The framerate limiter prevents the framerate from going above its target framerate,
            // which in practice means that the target framerate is not actually reached.
            // Settings its target framerate slightly higher prevents this.
            frame_rate_limiter: FrameRateLimiter::new((frame_rate as f64 * 1.05) as _),
            start_instant: Instant::now(),
            prev_instant: Instant::now(),
            frame_index: 0,
        })
    }

    pub fn on_frame_arrived(&mut self, frame: &mut Frame) -> Result<(), Error> {
        let Self {
            downscaler,
            downscaled,
            encoder,
            queue,
            frame_rate_limiter,
            start_instant,
            prev_instant,
            frame_index,
        } = self;
        if frame_rate_limiter.should_skip() {
            return Ok(());
        }
        downscaler.downscale(frame.as_raw_texture(), &downscaled)?;
        let output_buffer = if *frame_index < NUM_BUFFERS {
            encoder.create_output_buffer()?
        } else {
            queue.pop()?
        };
        encoder.encode(
            *frame_index,
            NVencBufferFormat::ARGB,
            downscaled.texture(),
            &output_buffer,
        )?;
        queue.push(output_buffer)?;
        let now = Instant::now();
        debug!(
            "Frame {frame_index} captured at {:?} ({:?} since previous frame)",
            now - *start_instant,
            now - *prev_instant
        );
        *prev_instant = now;
        *frame_index += 1;
        Ok(())
    }
}

/// Captures the primary monitor as H.264 video, resized to `resolution`,
/// with frame-rate reduced to `frame_rate`, and a constant bitrate of `bitrate` bits per second.
///
/// The returned H.264 video stream has a resolution of at most `resolution` pixels
/// and a frame-rate of roughly `frame_rate` FPS.
/// No frame interpolation is performed to keep latency minimal.
///
/// Note that frames are usually only generated when something changes on-screen.
/// Keep this in mind when measuring FPS.
///
/// Each frame consists of the encoded bytes and a boolean indicating if the frame is a keyframe.
pub fn capture(
    resolution: (u32, u32),
    frame_rate: u32,
    bitrate: u32,
) -> Result<impl Iterator<Item = Output>, Error> {
    let (width, height) = resolution;
    info!("Creating capture targeting {width}x{height}, {frame_rate} FPS, {bitrate} bit/s ");

    let (output_sender, output_receiver) = mpsc::sync_channel(2);
    let (encoder_queue, reader_queue) = SyncQueue::new(NUM_BUFFERS);
    let reader_thread_handle = std::thread::spawn(move || -> Result<(), Error> {
        let mut queue = reader_queue;
        let mut next = |i| {
            let output_buffer = queue.pop()?;
            let lock = AsyncBitStream::try_lock(&output_buffer)?;
            let picture_type = lock.picture_type();
            if picture_type == NVencPicType::UNKNOWN {
                warn!("Unknown NVENC picture type generated.");
            }
            let is_keyframe = picture_type == NVencPicType::IDR;
            let encoded_bytes = lock.as_slice().to_vec();
            drop(lock);
            queue.push(output_buffer)?;
            debug!("Frame {i} encoded to {} bytes", encoded_bytes.len());
            Ok((encoded_bytes, is_keyframe))
        };
        for i in 0.. {
            output_sender.send(next(i))?;
        }
        Ok(())
    });
    let encoder_thread_handle = std::thread::spawn(move || -> Result<(), Error> {
        let monitor = Monitor::primary()?;
        let item: windows_capture::settings::GraphicsCaptureItemType = monitor.try_into()?;
        let settings = Settings::new(
            // Item to capture
            item,
            // Capture cursor settings
            CursorCaptureSettings::WithCursor,
            // Draw border settings
            DrawBorderSettings::WithoutBorder,
            // Secondary window settings, if you want to include secondary windows in the capture
            SecondaryWindowSettings::Default,
            // Minimum interval between eligible updates. This limits the update rate but does not
            // guarantee a constant frame rate. Default leaves the Windows setting unchanged.
            MinimumUpdateIntervalSettings::Custom(Duration::ZERO),
            // Dirty region settings
            DirtyRegionSettings::ReportOnly,
            // The desired color format for the captured frame.
            // BGRA8 is the fastest because it is the default color of Windows desktop surfaces.
            ColorFormat::Bgra8,
            // Additional flags for the capture settings that will be passed to the user-defined `new` function.
            (encoder_queue, resolution, frame_rate, bitrate),
        );
        Capture::start(settings)?;
        Ok(())
    });
    Ok(Iter {
        encoder_thread_handle: Some(encoder_thread_handle),
        reader_thread_handle: Some(reader_thread_handle),
        receiver: Some(output_receiver),
    })
}

struct Iter {
    encoder_thread_handle: Option<thread::JoinHandle<Result<(), Error>>>,
    reader_thread_handle: Option<thread::JoinHandle<Result<(), Error>>>,
    receiver: Option<mpsc::Receiver<Output>>,
}

impl Iterator for Iter {
    type Item = Output;

    fn next(&mut self) -> Option<Self::Item> {
        if self.encoder_thread_handle.as_ref().unwrap().is_finished()
            || self.reader_thread_handle.as_ref().unwrap().is_finished()
        {
            return None;
        }
        self.receiver.as_mut().unwrap().recv().ok()
    }
}

impl Drop for Iter {
    fn drop(&mut self) {
        info!("Joining encoder and reader threads");
        // Drop receiver first to that the other threads exit automatically,
        // emitting Error::ChannelDisconnected.
        self.receiver.take().unwrap();
        match join_thread(self.encoder_thread_handle.take().unwrap()) {
            Ok(()) | Err(Error::ChannelDisconnected) => {}
            Err(err) => error!("The encoder thread raised an error: {err}"),
        }
        match join_thread(self.reader_thread_handle.take().unwrap()) {
            Ok(()) | Err(Error::ChannelDisconnected) => {}
            Err(err) => error!("The reader thread raised an error: {err}"),
        }
    }
}

fn join_thread<T>(handle: thread::JoinHandle<T>) -> T {
    match handle.join() {
        Ok(value) => value,
        Err(err) => std::panic::resume_unwind(err),
    }
}

/// Information about the captured screen.
pub struct ScreenInfo {
    pub width: u32,
    pub height: u32,
    pub frame_rate: u32,
}

/// Returns information about the monitor that [capture] captures.
pub fn screen_info() -> Result<ScreenInfo, MonitorError> {
    let monitor = Monitor::primary()?;
    Ok(ScreenInfo {
        width: monitor.width()?,
        height: monitor.height()?,
        frame_rate: monitor.refresh_rate()?,
    })
}
