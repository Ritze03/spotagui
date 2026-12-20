//! Loudness normalization for the decoded sources: the gain a song is played at, from the
//! loudness tags in its file.
//!
//! *Why tags and no analysis*: reading two tag fields is instant; measuring a song's loudness
//! means decoding all of it before the first note. A file with no tag plays unchanged (known
//! limit; an on-the-fly analysis would be a streaming EBU R128 meter, about 150 lines or one
//! more crate, run before play or in the background with a late gain change).
//!
//! *Reference level*: Spotify's normalization (librespot, Soloist) targets about -14 LUFS.
//! ReplayGain 2.0 tags are relative to -18 LUFS, so a tag gain is raised by 4 dB to land on
//! Spotify's level; EBU R128 tags (`R128_TRACK_GAIN`, 1/256 dB) are relative to -23 LUFS, so
//! they get 9 dB. A song then sounds as loud as a normalized Spotify song.
//! *Clipping*: with a known `REPLAYGAIN_TRACK_PEAK` the gain is lowered so peak * gain <= 1.0;
//! with no peak (always the case for R128) the gain never boosts, it only attenuates.

use std::sync::atomic::{AtomicBool, Ordering};

/// dB added to a ReplayGain 2.0 gain (-18 LUFS) to reach Spotify's -14 LUFS.
const REPLAYGAIN_TO_SPOTIFY_DB: f32 = 4.0;
/// dB added to an R128 gain (-23 LUFS) to reach -14 LUFS.
const R128_TO_SPOTIFY_DB: f32 = 9.0;

static NORMALIZE: AtomicBool = AtomicBool::new(false);

/// Follows `behavior.normalize_volume`; read when the next song is staged.
pub fn set_normalize(on: bool) {
  let was = NORMALIZE.swap(on, Ordering::Relaxed);
  #[cfg(feature = "local-files")]
  if on && !was {
    super::measure::measure_library_in_background();
  }
  #[cfg(not(feature = "local-files"))]
  let _ = was;
}

pub fn normalize_on() -> bool {
  NORMALIZE.load(Ordering::Relaxed)
}

/// The loudness tags of one file, as the raw strings the file carries.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LoudnessTags {
  pub track_gain: Option<String>,
  pub track_peak: Option<String>,
  pub r128_track_gain: Option<String>,
}

/// A number from a tag such as `-6.48 dB` or `0.98`; `None` when it is not a finite number.
fn parse_number(text: &str) -> Option<f32> {
  let text = text.trim();
  let text = text
    .strip_suffix("dB")
    .or_else(|| text.strip_suffix("db"))
    .or_else(|| text.strip_suffix("DB"))
    .unwrap_or(text);
  text.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// The linear gain for a song with `tags`: 1.0 when normalization is off, the file has no usable
/// gain tag, or the numbers are malformed.
#[cfg(test)]
pub fn gain_for(tags: &LoudnessTags, normalize_on: bool) -> f32 {
  if !normalize_on {
    return 1.0;
  }
  tag_gain(tags).unwrap_or(1.0)
}

/// The linear gain the tags give, `None` when they hold no usable gain (the song is then
/// measured instead).
pub fn tag_gain(tags: &LoudnessTags) -> Option<f32> {
  let replay = tags
    .track_gain
    .as_deref()
    .and_then(parse_number)
    .map(|db| db + REPLAYGAIN_TO_SPOTIFY_DB);
  let r128 = tags
    .r128_track_gain
    .as_deref()
    .and_then(|t| t.trim().parse::<i32>().ok())
    .map(|q| q as f32 / 256.0 + R128_TO_SPOTIFY_DB);
  let db = replay.or(r128)?;
  // Never more than +20 dB, whatever a tag claims.
  let mut gain = 10f32.powf(db.clamp(-60.0, 20.0) / 20.0);
  let peak = tags
    .track_peak
    .as_deref()
    .and_then(parse_number)
    .filter(|p| *p > 0.0);
  match peak {
    Some(p) => gain = gain.min(1.0 / p),
    None => gain = gain.min(1.0),
  }
  Some(gain)
}

/// Spotify's target level the measured songs are brought to.
pub const TARGET_LUFS: f64 = -14.0;

/// The linear gain that brings a song measured at `lufs` (integrated, gated) with sample peak
/// `peak` (linear, 1.0 = full scale) to [`TARGET_LUFS`], never past the point where its peak
/// would clip and never more than +20 dB. A silent or non-finite measurement gives 1.0.
pub fn gain_from_measure(lufs: f64, peak: f64) -> f32 {
  if !lufs.is_finite() || !peak.is_finite() || peak <= 0.0 {
    return 1.0;
  }
  let db = (TARGET_LUFS - lufs).clamp(-60.0, 20.0);
  let gain = 10f64.powf(db / 20.0);
  gain.min(1.0 / peak) as f32
}

/// The gain for the song at `path` under the current setting. Reads tags only when
/// normalization is on.
#[cfg(feature = "local-files")]
pub fn file_gain(path: &std::path::Path) -> f32 {
  if !normalize_on() {
    return 1.0;
  }
  // A temp file is a download of a streaming source: tags only, nothing worth caching by path.
  let store = (!path.starts_with(std::env::temp_dir())).then(super::measure::global_store);
  let gain = file_gain_with(path, true, store, super::measure::PLAY_WAIT);
  if gain.is_none() {
    // Too slow to wait for: this song plays unchanged now, and is measured next at the front.
    super::measure::measure_soon(path);
  }
  gain.unwrap_or(1.0)
}

/// `Some(gain)` when the song's gain is known (tags, the `store`, or measured within `budget`),
/// `None` when measuring would take longer than `budget`. A song that cannot be decoded is
/// `Some(1.0)`. Nothing is measured with `normalize` off or without a `store`.
#[cfg(feature = "local-files")]
pub(super) fn file_gain_with(
  path: &std::path::Path,
  normalize: bool,
  store: Option<&super::measure::Store>,
  budget: std::time::Duration,
) -> Option<f32> {
  use lofty::config::ParseOptions;
  use lofty::file::TaggedFileExt;
  use lofty::probe::Probe;
  use lofty::tag::ItemKey;

  if !normalize {
    return Some(1.0);
  }
  if let Ok(tagged) =
    Probe::open(path).and_then(|p| p.options(ParseOptions::new().read_cover_art(false)).read())
  {
    let mut tags = LoudnessTags::default();
    for tag in tagged.tags() {
      let get = |key| tag.get_string(key).map(str::to_owned);
      tags.track_gain = tags
        .track_gain
        .take()
        .or_else(|| get(ItemKey::ReplayGainTrackGain));
      tags.track_peak = tags
        .track_peak
        .take()
        .or_else(|| get(ItemKey::ReplayGainTrackPeak));
      tags.r128_track_gain = tags
        .r128_track_gain
        .take()
        .or_else(|| get(ItemKey::R128TrackGain));
    }
    // Tags win when present.
    if let Some(gain) = tag_gain(&tags) {
      return Some(gain);
    }
  }
  match store {
    Some(store) => store.gain_of(path, budget),
    None => Some(1.0),
  }
}

/// Without tag reading every file plays unchanged.
#[cfg(not(feature = "local-files"))]
pub fn file_gain(_path: &std::path::Path) -> f32 {
  1.0
}

#[cfg(test)]
mod tests {
  use super::*;

  fn tags(gain: Option<&str>, peak: Option<&str>, r128: Option<&str>) -> LoudnessTags {
    LoudnessTags {
      track_gain: gain.map(str::to_owned),
      track_peak: peak.map(str::to_owned),
      r128_track_gain: r128.map(str::to_owned),
    }
  }

  fn db(gain: f32) -> f32 {
    20.0 * gain.log10()
  }

  #[test]
  fn off_leaves_the_song_unchanged() {
    assert_eq!(
      gain_for(&tags(Some("-9 dB"), Some("0.5"), None), false),
      1.0
    );
  }

  #[test]
  fn a_song_without_tags_is_unchanged() {
    assert_eq!(gain_for(&LoudnessTags::default(), true), 1.0);
  }

  #[test]
  fn a_loud_song_is_lowered_to_spotifys_level() {
    // -10 dB against -18 LUFS is -6 dB against -14 LUFS.
    let g = gain_for(&tags(Some("-10.00 dB"), None, None), true);
    assert!((db(g) + 6.0).abs() < 0.01);
  }

  #[test]
  fn a_quiet_song_is_not_boosted_without_a_peak() {
    assert_eq!(gain_for(&tags(Some("+3.0 dB"), None, None), true), 1.0);
  }

  #[test]
  fn a_boost_stops_where_the_peak_would_clip() {
    // +3 dB tag = +7 dB, but a peak of 0.8 allows 1.25 (+1.9 dB).
    let g = gain_for(&tags(Some("3.0"), Some("0.8"), None), true);
    assert!((g - 1.25).abs() < 1e-4);
  }

  #[test]
  fn a_boost_below_the_peak_limit_is_kept() {
    let g = gain_for(&tags(Some("-3.0"), Some("0.1"), None), true);
    assert!((db(g) - 1.0).abs() < 0.01);
  }

  #[test]
  fn r128_gain_is_read_in_q7_8_against_minus_23_lufs() {
    // -2560/256 = -10 dB, +9 dB to -14 LUFS = -1 dB.
    let g = gain_for(&tags(None, None, Some("-2560")), true);
    assert!((db(g) + 1.0).abs() < 0.01);
  }

  #[test]
  fn replaygain_wins_over_r128() {
    let g = gain_for(&tags(Some("-10"), None, Some("0")), true);
    assert!((db(g) + 6.0).abs() < 0.01);
  }

  #[test]
  fn malformed_values_are_ignored() {
    assert_eq!(gain_for(&tags(Some("loud"), None, Some("x")), true), 1.0);
    assert_eq!(gain_for(&tags(Some("NaN"), None, None), true), 1.0);
    // A bad peak is ignored, the good gain stays.
    let g = gain_for(&tags(Some("-10"), Some("??"), None), true);
    assert!((db(g) + 6.0).abs() < 0.01);
    // A zero or negative peak is no peak.
    let g = gain_for(&tags(Some("-10"), Some("0"), None), true);
    assert!((db(g) + 6.0).abs() < 0.01);
  }

  /// Real files made by ffmpeg (skipped where it is not installed), read by the real tag code and
  /// decoded through the real source chain; the level is measured on the samples.
  #[cfg(feature = "local-files")]
  mod real_files {
    use super::super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::Duration;

    fn dir() -> PathBuf {
      let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
      let d = base.join("row-147-files");
      std::fs::create_dir_all(&d).unwrap();
      d
    }

    /// A 1 kHz tone of amplitude 0.1 (-20 dBFS) with `tags`; `None` when ffmpeg is missing.
    fn make(name: &str, tags: &[(&str, &str)]) -> Option<PathBuf> {
      let path = dir().join(name);
      let mut cmd = Command::new("ffmpeg");
      cmd.args(["-y", "-v", "error", "-f", "lavfi", "-i"]);
      cmd.arg("sine=frequency=1000:duration=1:sample_rate=44100,volume=0.1");
      for (k, v) in tags {
        cmd.arg("-metadata").arg(format!("{k}={v}"));
      }
      cmd.arg(&path);
      match cmd.status() {
        Ok(s) if s.success() => Some(path),
        _ => None,
      }
    }

    fn rms(path: &Path, gain: f32) -> f32 {
      let source = crate::infra::audio::player::open_with_gain(path, gain).unwrap();
      let samples: Vec<f32> = source.collect();
      assert!(samples.len() > 40_000);
      // Skip the codec's start-up so the sine is steady.
      let body = &samples[4_000..samples.len() - 4_000];
      (body.iter().map(|s| s * s).sum::<f32>() / body.len() as f32).sqrt()
    }

    fn db_change(path: &Path, normalize: bool) -> f32 {
      let gain = file_gain_with(path, normalize, None, Duration::ZERO).unwrap();
      20.0 * (rms(path, gain) / rms(path, 1.0)).log10()
    }

    #[test]
    fn replaygain_tagged_files_change_level_by_the_expected_db_and_only_when_on() {
      // (file, tags, expected dB with Normalize on). -6 dB tag + 4 = -2 dB.
      let cases: [(&str, &[(&str, &str)], f32); 5] = [
        (
          "rg.flac",
          &[
            ("REPLAYGAIN_TRACK_GAIN", "-6.00 dB"),
            ("REPLAYGAIN_TRACK_PEAK", "0.1"),
          ],
          -2.0,
        ),
        (
          "rg.mp3",
          &[
            ("REPLAYGAIN_TRACK_GAIN", "-6.00 dB"),
            ("REPLAYGAIN_TRACK_PEAK", "0.1"),
          ],
          -2.0,
        ),
        (
          "rg.ogg",
          &[
            ("REPLAYGAIN_TRACK_GAIN", "-6.00 dB"),
            ("REPLAYGAIN_TRACK_PEAK", "0.1"),
          ],
          -2.0,
        ),
        // -1 dB tag + 4 = +3 dB boost, the 0.1 peak leaves 20 dB of room.
        (
          "boost.flac",
          &[
            ("REPLAYGAIN_TRACK_GAIN", "-1.00 dB"),
            ("REPLAYGAIN_TRACK_PEAK", "0.1"),
          ],
          3.0,
        ),
        // 0 dB tag + 4 = +4 dB, but a peak of 0.8 stops it at 1/0.8 = +1.94 dB.
        (
          "clamp.flac",
          &[
            ("REPLAYGAIN_TRACK_GAIN", "0.00 dB"),
            ("REPLAYGAIN_TRACK_PEAK", "0.8"),
          ],
          1.94,
        ),
      ];
      let mut ran = 0;
      for (name, tags, expect) in cases {
        let Some(path) = make(name, tags) else { return };
        let on = db_change(&path, true);
        eprintln!("{name}: {on:.2} dB with Normalize on (wanted {expect})");
        assert!(
          (on - expect).abs() < 0.5,
          "{name}: {on} dB, wanted {expect}"
        );
        assert!(
          db_change(&path, false).abs() < 0.05,
          "{name} changed with Normalize off"
        );
        ran += 1;
      }
      assert_eq!(ran, 5);
    }

    #[test]
    fn an_untagged_file_plays_unchanged_with_normalize_on() {
      let Some(path) = make("plain.flac", &[]) else {
        return;
      };
      assert_eq!(file_gain_with(&path, true, None, Duration::ZERO), Some(1.0));
      assert!(db_change(&path, true).abs() < 0.05);
    }

    #[test]
    fn an_opus_file_with_an_r128_tag_reads_minus_one_db() {
      // Opus is not decodable in this build (no codec), so only the tag reading is checked.
      let Some(path) = make("r128.opus", &[("R128_TRACK_GAIN", "-2560")]) else {
        return;
      };
      let gain = file_gain_with(&path, true, None, Duration::ZERO).unwrap();
      assert!((20.0 * gain.log10() + 1.0).abs() < 0.05, "gain {gain}");
    }
  }
}
