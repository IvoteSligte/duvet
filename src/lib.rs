use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use nvenc::sys::enums::{NVencBufferFormat, NVencPicType};
use tracing::{debug, error, info, warn};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
// TODO: rewrite windows_capture so it does not depend on rayon to reduce the number of (unused) dependencies
use windows_capture::{dxgi_duplication_api::DxgiDuplicationApi, monitor::Monitor};

use downscaler::Downscaler;
use encoder::Encoder;
use util::{FrameRateLimiter, SyncQueue};

mod downscaler;
mod encoder;
mod error;
mod util;

pub use error::Error;

// NOTE: cursor movements also generate frames, should these frames be ignored? since they bloat the FPS
// can also be resolved by disabling the cursor and drawing it manually...

const NUM_BUFFERS: usize = 3;

type Output = Result<(Vec<u8>, bool), Error>;

/// The returned H.264 video stream has a resolution of at most `resolution` pixels
/// and a frame-rate of roughly `frame_rate` FPS.
///
/// Each frame consists of the encoded bytes and a boolean indicating if the frame is a keyframe.
pub fn capture(
    resolution: (u32, u32),
    frame_rate: u32,
    bitrate: u32,
) -> Result<impl Iterator<Item = Output>, Error> {
    let (width, height) = resolution;
    info!("Creating capture targeting {width}x{height}, {frame_rate} FPS, {bitrate} bit/s ");

    let monitor = Monitor::primary()?;
    let mut duplication = DxgiDuplicationApi::new(monitor)?;
    let downscaler = Downscaler::new(
        duplication.device().clone(),
        duplication.device_context().clone(),
    )?;
    let downscaled = downscaler.create_output(DXGI_FORMAT_B8G8R8A8_UNORM, resolution)?;
    let (init_sender, init_receiver) = mpsc::sync_channel(1);
    let (encoder_queue, reader_queue) = SyncQueue::new(NUM_BUFFERS);
    let (output_sender, output_receiver) = mpsc::sync_channel(2);
    let encoder_thread_handle = std::thread::spawn(move || -> Result<(), Error> {
        // Using a one-shot channel as workaround for Encoder not being Send
        // to send an init error to the main thread.
        let mut encoder = match Encoder::new(duplication.device(), resolution, frame_rate, bitrate)
        {
            Ok(encoder) => {
                init_sender.send(Ok(()))?;
                encoder
            }
            Err(err) => {
                init_sender.send(Err(err))?;
                return Ok(());
            }
        };
        let mut queue = encoder_queue;
        let mut frame_rate_limiter = FrameRateLimiter::new(frame_rate);
        let start_instant = Instant::now();
        let mut prev_instant = Instant::now();
        for i in 0.. {
            frame_rate_limiter.tick();
            let frame = duplication.acquire_next_frame(u32::MAX)?;
            downscaler.downscale(frame.texture(), &downscaled)?;
            let output_buffer = if i < NUM_BUFFERS {
                encoder.create_output_buffer()?
            } else {
                queue.pop()?
            };
            encoder.encode(
                i,
                NVencBufferFormat::ARGB,
                downscaled.texture(),
                &output_buffer,
            )?;
            queue.push(output_buffer)?;
            let now = Instant::now();
            debug!(
                "Frame {i} captured {:?} after previous frame ({:?})",
                now - start_instant,
                now - prev_instant
            );
            prev_instant = now;
        }
        Ok(())
    });
    let reader_thread_handle = std::thread::spawn(move || -> Result<(), Error> {
        let mut queue = reader_queue;
        let mut next = |i| {
            let output_buffer = queue.pop()?;
            let lock = output_buffer.try_lock()?;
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
    init_receiver.recv()??;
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

pub struct ScreenInfo {
    pub width: u32,
    pub height: u32,
    pub frame_rate: u32,
}

pub fn screen_info() -> Result<ScreenInfo, Error> {
    let monitor = Monitor::primary()?;
    Ok(ScreenInfo {
        width: monitor.width()?,
        height: monitor.height()?,
        frame_rate: monitor.refresh_rate()?,
    })
}
