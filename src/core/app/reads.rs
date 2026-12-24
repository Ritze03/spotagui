//! The window's reads run beside the IoEvent pump (`runtime/pump.rs`), so an action of the user's
//! never waits behind one. What a read brings is then possibly older than an action that was
//! taken while it ran; this is the guard.
//!
//! Why a guard and not an order: the serial pump ordered a read and a write by running them one
//! after the other, which is the delay the user complained about ("it should be fast in the GUI
//! and handle the rest in the back").

use super::*;

/// Where the writes stood when a read began.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReadMark {
  seq: u64,
  queue_seq: u64,
  /// A write was dispatched and not done yet: the answer may show the state before it.
  pending: bool,
}

/// A start that replaces whatever plays.
fn is_full_start(event: &IoEvent) -> bool {
  matches!(event, IoEvent::StartPlayback(context, uris, _) if context.is_some() || uris.is_some())
}

/// Whether `event` changes which songs are queued or playing (and not only how).
pub(super) fn is_queue_write(event: &IoEvent) -> bool {
  is_write(event)
    && !matches!(
      event,
      IoEvent::PausePlayback | IoEvent::Seek(_) | IoEvent::StartPlayback(None, None, None)
    )
}

/// Whether `event` changes what the player does or holds.
pub(super) fn is_write(event: &IoEvent) -> bool {
  matches!(
    event,
    IoEvent::StartPlayback(..)
      | IoEvent::ResumeSpotifyContext(..)
      | IoEvent::PlayQueueEntry(..)
      | IoEvent::PausePlayback
      | IoEvent::NextTrack
      | IoEvent::PreviousTrack
      | IoEvent::ForcePreviousTrack
      | IoEvent::Seek(_)
      | IoEvent::Shuffle(_)
      | IoEvent::Repeat(_)
      | IoEvent::AddItemToQueue(_)
      | IoEvent::RemoveQueueEntry(..)
      | IoEvent::SetUserQueue(_)
      | IoEvent::AdvanceNativeQueue
      | IoEvent::TransferPlaybackToDevice(..)
  )
}

impl App {
  /// Whether reads run beside the pump: the window's engine only (it is the one that hands the
  /// queue over). The terminal and browser frontends keep the serial pump.
  pub(crate) fn reads_beside_pump(&self) -> bool {
    self.queue_delegation
  }

  /// A start on its way to the pump.
  pub(super) fn note_start_waits(&mut self, event: &IoEvent) {
    if is_full_start(event) && self.reads_beside_pump() {
      self.starts_waiting += 1;
    }
  }

  /// The pump took `event`: whether it is a start a newer one already waits behind. It is then
  /// not sent at all: the last intention wins, and each start costs a request.
  pub(crate) fn start_is_superseded(&mut self, event: &IoEvent) -> bool {
    if !is_full_start(event) || !self.reads_beside_pump() {
      return false;
    }
    self.starts_waiting = self.starts_waiting.saturating_sub(1);
    // A party's starts carry their own place and pause with them.
    self.starts_waiting > 0 && self.party_session().is_none()
  }

  /// Taken by a read before its request.
  pub(crate) fn read_mark(&self) -> ReadMark {
    #[cfg(feature = "soloist")]
    let pending = self.soloist_press.waits_in_pump();
    #[cfg(not(feature = "soloist"))]
    let pending = false;
    ReadMark {
      seq: self.write_seq,
      queue_seq: self.queue_write_seq,
      pending,
    }
  }

  /// Whether a write crossed the poll that took `mark` and found `item`: its answer is then not
  /// stored. A poll naming the song Soloist itself reports is current whatever was pressed (the
  /// overlay writes the rest), and is what brings that song's title.
  pub(crate) fn poll_is_stale(&self, mark: ReadMark, item: Option<&str>) -> bool {
    let crossed = mark.pending || mark.seq != self.write_seq;
    let current = item.is_some() && item == self.soloist_reported_uri().as_deref();
    self.reads_beside_pump() && crossed && !current
  }

  /// Whether a start, a skip or a queue edit crossed the queue read that took `mark`.
  pub(crate) fn queue_read_is_stale(&self, mark: ReadMark) -> bool {
    self.reads_beside_pump() && (mark.pending || mark.queue_seq != self.queue_write_seq)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::app::test_support::session_free_app;

  #[test]
  fn a_start_with_a_newer_one_behind_it_is_not_sent() {
    let (mut app, rx) = session_free_app();
    app.enable_queue_delegation();
    let start = |name: &str| {
      IoEvent::StartPlayback(None, Some(vec![format!("spotify:track:{name}")]), Some(0))
    };
    app.dispatch(start("a"));
    app.dispatch(IoEvent::StartPlayback(None, None, None));
    app.dispatch(start("b"));
    let taken: Vec<bool> = rx
      .try_iter()
      .map(|event| app.start_is_superseded(&event))
      .collect();
    assert_eq!(taken, [true, false, false]);
  }

  #[test]
  fn a_read_that_a_write_crossed_is_stale_only_beside_the_pump() {
    let (mut app, _rx) = session_free_app();
    let mark = app.read_mark();
    app.dispatch(IoEvent::NextTrack);
    assert!(
      !app.queue_read_is_stale(mark),
      "the serial pump ordered them"
    );
    app.enable_queue_delegation();
    assert!(app.queue_read_is_stale(mark) && app.poll_is_stale(mark, None));
    let mark = app.read_mark();
    app.dispatch(IoEvent::GetQueue);
    #[cfg(not(feature = "soloist"))]
    assert!(!app.queue_read_is_stale(mark));
    #[cfg(feature = "soloist")]
    assert!(
      app.queue_read_is_stale(mark),
      "the skip still waits in the pump"
    );
  }
}
