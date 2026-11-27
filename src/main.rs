use std::time::{Duration, Instant};

use windows::Win32::Foundation::TRUE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
// TODO: rewrite windows_capture so it does not depend on rayon to reduce the number of (unused) dependencies
use nvenc::sys::enums::NVencBufferFormat;
use windows_capture::{dxgi_duplication_api::DxgiDuplicationApi, monitor::Monitor};

use downscaler::Downscaler;
use encoder::Encoder;
use util::SyncQueue;

mod downscaler;
mod encoder;
mod error;
mod util;

pub use error::Error;

const RESOLUTION: (u32, u32) = (1920, 1080);
const BITRATE: u32 = 8_000_000;
const NUM_BUFFERS: usize = 3;
const NUM_FRAMES: usize = 300;

// TODO: frame-rate limiter
// TODO: test with multiple downscale output textures
// TODO: test without console writes every frame as that can be a bottleneck on Windows
// TODO: test async vs sync encoding

struct Queries {
    disjoint: ID3D11Query,
    start: ID3D11Query,
    pre_encode: ID3D11Query,
    end: ID3D11Query,
}

pub fn create_query(
    device: &ID3D11Device,
    query_type: D3D11_QUERY,
) -> windows::core::Result<ID3D11Query> {
    unsafe {
        let desc = D3D11_QUERY_DESC {
            Query: query_type,
            MiscFlags: 0,
        };
        let mut query = None;
        device.CreateQuery(&desc, Some(&mut query))?;
        Ok(query.unwrap())
    }
}

unsafe fn get_data<T>(
    context: &ID3D11DeviceContext,
    query: &ID3D11Query,
    output: &mut T,
) -> windows::core::Result<()> {
    unsafe {
        context.GetData(
            query,
            Some(output as *mut _ as _),
            size_of_val(output) as _,
            0,
        )
    }
}

fn main() -> Result<(), Error> {
    let monitor = Monitor::primary()?;
    let frame_rate = monitor.refresh_rate()?;
    let mut duplication = DxgiDuplicationApi::new(monitor)?;
    let downscaler = Downscaler::new(
        duplication.device().clone(),
        duplication.device_context().clone(),
    )?;
    let mut encoder = Encoder::new(duplication.device(), RESOLUTION, frame_rate, BITRATE)?;
    let (mut queue, mut queue2) = SyncQueue::new(NUM_BUFFERS);
    for _ in 0..NUM_BUFFERS {
        let queries = Queries {
            disjoint: create_query(duplication.device(), D3D11_QUERY_TIMESTAMP_DISJOINT)?,
            start: create_query(duplication.device(), D3D11_QUERY_TIMESTAMP)?,
            pre_encode: create_query(duplication.device(), D3D11_QUERY_TIMESTAMP)?,
            end: create_query(duplication.device(), D3D11_QUERY_TIMESTAMP)?,
        };
        let downscaled = downscaler.create_output(DXGI_FORMAT_B8G8R8A8_UNORM, RESOLUTION)?;
        let buffer = encoder.create_output_buffer()?;
        queue2.push((queries, downscaled, buffer))?;
    }
    let device_context = duplication.device_context().clone();
    let handle = std::thread::spawn(move || -> Result<(), Error> {
        let mut queue = queue2;
        for i in 0..NUM_FRAMES {
            let (queries, downscaled, buffer) = queue.pop()?;
            let lock = buffer.try_lock()?;
            let encoded_bytes = lock.as_slice().to_vec();
            drop(lock);
            unsafe {
                let mut disjoint = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
                let mut start = 0u64;
                let mut pre_encode = 0u64;
                let mut end = 0u64;
                get_data(&device_context, &queries.disjoint, &mut disjoint)?;
                get_data(&device_context, &queries.start, &mut start)?;
                get_data(&device_context, &queries.pre_encode, &mut pre_encode)?;
                get_data(&device_context, &queries.end, &mut end)?;
                if disjoint.Disjoint != TRUE && disjoint.Frequency != 0 {
                    // if measurements are reliable
                    let downscaling_elapsed = Duration::from_nanos(
                        ((pre_encode - start) as u128 * 1_000_000_000 / disjoint.Frequency as u128)
                            as u64,
                    );
                    let encoding_elapsed = Duration::from_nanos(
                        ((end - pre_encode) as u128 * 1_000_000_000 / disjoint.Frequency as u128)
                            as u64,
                    );
                    let total_elapsed = Duration::from_nanos(
                        ((end - start) as u128 * 1_000_000_000 / disjoint.Frequency as u128) as u64,
                    );
                    println!(
                        "Elapsed: downscaling = {:?}, encoding = {:?}, total = {:?}",
                        downscaling_elapsed, encoding_elapsed, total_elapsed
                    );
                }
            }
            queue.push((queries, downscaled, buffer))?;
            println!("Frame {i} encoded to {} bytes", encoded_bytes.len());
        }
        Ok(())
    });
    let start_instant = Instant::now();
    let mut prev_instant = Instant::now();
    for i in 0..NUM_FRAMES {
        let pre_acquire = Instant::now();
        let frame = duplication.acquire_next_frame(u32::MAX)?;
        println!("Acquiring frame took {:?}", pre_acquire.elapsed());
        let (queries, downscaled, output_buffer) = queue.pop()?;
        let context = downscaler.device_context();
        unsafe {
            context.Begin(&queries.disjoint);
            context.End(&queries.start);
            downscaler.downscale(frame.texture(), &downscaled)?;
            context.End(&queries.pre_encode);
            encoder.encode(
                i,
                NVencBufferFormat::ARGB,
                downscaled.texture(),
                &output_buffer,
            )?;
            context.End(&queries.end);
            context.End(&queries.disjoint);
        }
        queue.push((queries, downscaled, output_buffer))?;
        let now = Instant::now();
        println!(
            "Frame {i} at {:?} with {:?} since previous frame",
            now - start_instant,
            now - prev_instant
        );
        prev_instant = now;
    }
    match handle.join() {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(err),
        Err(join_err) => std::panic::resume_unwind(join_err),
    }
    println!(
        "Average FPS: {:.1}",
        300.0 / start_instant.elapsed().as_secs_f64()
    );
    Ok(())
}
