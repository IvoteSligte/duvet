use std::time::Instant;

use duvet::Error;

const RESOLUTION: (u32, u32) = (1920, 1080);
const BITRATE: u32 = 8_000_000;
const FRAME_RATE: u32 = 100;
const NUM_FRAMES: usize = 300;

fn main() -> Result<(), Error> {
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::filter::EnvFilter::builder()
                .with_default_directive(tracing::level_filters::LevelFilter::DEBUG.into())
                .from_env_lossy(),
        )
        .with(tracing_subscriber::fmt::layer().without_time())
        .init();

    let mut video = duvet::capture(RESOLUTION, FRAME_RATE, BITRATE)?;
    let start_instant = Instant::now();
    for frame_result in video.by_ref().take(NUM_FRAMES) {
        let (_encoded_bytes, _is_keyframe) = frame_result?;
    }
    println!(
        "Average FPS: {:.1}",
        NUM_FRAMES as f64 / start_instant.elapsed().as_secs_f64()
    );
    // Only drop video here because it stops the stream, which can take a few seconds,
    // which would mess with the FPS measurement.
    drop(video);
    Ok(())
}
