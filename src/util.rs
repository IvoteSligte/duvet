use std::sync::mpsc;
use std::time::{Duration, Instant};

use fps_ticker::Fps;

// Adapted from the gcd crate
pub const fn gcd(a: u32, b: u32) -> u32 {
    // variable names based off euclidean division equation: a = b · q + r
    let (mut a, mut b) = if a > b { (a, b) } else { (b, a) };
    while b != 0 {
        std::mem::swap(&mut a, &mut b);
        b %= a;
    }
    a
}

pub struct SyncQueue<T> {
    sender: mpsc::SyncSender<T>,
    receiver: mpsc::Receiver<T>,
}

impl<T> SyncQueue<T> {
    pub fn new(capacity: usize) -> (Self, Self) {
        // Create bidirectional channel as two unidirectional channels
        let (a_sender, b_receiver) = mpsc::sync_channel(capacity);
        let (b_sender, a_receiver) = mpsc::sync_channel(capacity);
        let a = Self {
            sender: a_sender,
            receiver: a_receiver,
        };
        let b = Self {
            sender: b_sender,
            receiver: b_receiver,
        };
        (a, b)
    }

    #[inline(always)]
    pub fn push(&mut self, value: T) -> Result<(), mpsc::SendError<T>> {
        self.sender.send(value)
    }

    #[inline(always)]
    pub fn pop(&mut self) -> Result<T, mpsc::RecvError> {
        self.receiver.recv()
    }
}

pub struct FrameRateLimiter {
    target_frame_duration: Duration,
    deadline: Instant,
    fps: Fps,
}

impl FrameRateLimiter {
    pub fn new(target_frame_rate: u32) -> Self {
        Self {
            target_frame_duration: Duration::from_secs(1) / target_frame_rate,
            deadline: Instant::now(),
            fps: Fps::default(),
        }
    }

    #[must_use]
    pub fn should_skip(&mut self) -> bool {
        let now = Instant::now();
        self.fps.tick();
        let frame_rate = self.fps.avg();
        if frame_rate == 0.0 {
            return false;
        }
        let frame_duration = Duration::from_secs_f64(1.0 / frame_rate);
        if now + frame_duration > self.deadline {
            self.deadline = Instant::max(now, self.deadline) + self.target_frame_duration;
            return false;
        }
        // It is estimated that the next frame will arrive before the deadline,
        // so skip the current frame.
        true
    }
}
