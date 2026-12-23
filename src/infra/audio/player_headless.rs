//! The playtest's output with no audio device (`runtime/playtest/`): the player's queue is read in
//! real time and the samples are thrown away, so position, pause, seek and the end of a song
//! behave as with a device. Off unless the run asked for it; no other test changes.

use super::*;

/// Set by `tools/playtest.sh` for its own processes.
const SWITCH: &str = "SPOTAGUI_PLAYTEST_HEADLESS";

/// How many samples are read between two looks at the clock.
const BATCH: u32 = 32;

pub(super) fn sink() -> Option<Sink> {
  std::env::var_os(SWITCH)?;
  let (player, mut output) = Player::new();
  let (keepalive, stop) = mpsc::channel::<()>();
  std::thread::spawn(move || {
    let start = Instant::now();
    let mut played = Duration::ZERO;
    while stop.recv_timeout(Duration::from_millis(2)) == Err(mpsc::RecvTimeoutError::Timeout) {
      let due = start.elapsed();
      while played < due {
        let per_second = u64::from(output.sample_rate().get()) * u64::from(output.channels().get());
        for _ in 0..BATCH {
          output.next();
        }
        played += Duration::from_nanos(1_000_000_000 * u64::from(BATCH) / per_second.max(1));
      }
    }
  });
  Some(Sink {
    player: Arc::new(player),
    _keepalive: keepalive,
    lost: Arc::new(AtomicBool::new(false)),
    // No device to compare the OS default with.
    device_name: None,
  })
}
