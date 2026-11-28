use std::time::Instant;

use duvet::Error;

const RESOLUTION: (u32, u32) = (1920, 1080);
const BITRATE: u32 = 8_000_000;
const FRAME_RATE: u32 = 500;
const NUM_FRAMES: usize = 300;

fn main() -> Result<(), Error> {
    let video = duvet::capture(RESOLUTION, FRAME_RATE, BITRATE)?;
    let start_instant = Instant::now();
    let mut prev_instant = Instant::now();
    for (i, frame_result) in video.take(NUM_FRAMES).enumerate() {
        let (encoded_bytes, is_keyframe) = frame_result?;
        let now = Instant::now();
        println!(
            "Frame {i} at {:?} with {:?} since previous frame encoded to {} bytes (is keyframe: {})",
            now - start_instant,
            now - prev_instant,
            encoded_bytes.len(),
            is_keyframe,
        );
        prev_instant = now;
    }
    println!(
        "Average FPS: {:.1}",
        300.0 / start_instant.elapsed().as_secs_f64()
    );
    Ok(())
}
