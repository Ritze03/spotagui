//! The Local files list on the engine thread: every song under the music folder
//! (`behavior.local_music_path`) as one flat list. The runtime owns it the way it owns the Smart
//! DJ session: the list is not `App` state, never touches the engine's shared track table or the
//! browse scope, and does not vanish when another playlist opens. A scan runs on the blocking
//! pool at start, when the folder setting changes and when asked; each scan carries a generation,
//! and a result of an older generation is dropped. The window reads the result from the snapshot
//! (`Collections.local` and `Snapshot.local`); the view rules are in `egui_ui::model`.

use crate::core::plugin_api::TrackInfo;
use crate::egui_ui::cache::{folder_art, folder_mosaic};
use crate::egui_ui::link::Shared;
use crate::egui_ui::local_match::Matcher;
use crate::egui_ui::local_tree::LocalTree;
use crate::egui_ui::model::{
  local_cover_key, CollectionView, Collections, Kind, LocalState, LocalStatus, LocalWhy, LOCAL_KEY,
};
use crate::egui_ui::settings::LocalSwitches;
use crate::infra::local::{expand_home, LocalSource};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

/// What a scan reports.
pub(super) enum Event {
  /// Tags read so far, from the scan of `generation`.
  Progress {
    generation: u64,
    done: usize,
    total: usize,
  },
  /// The `playlist-cover` pictures the scan of `generation` found, as `(folder path, cover key)`;
  /// sent just before its `Done`, found on the same blocking thread.
  Covers {
    generation: u64,
    found: Vec<(String, String)>,
  },
  /// The mosaics of the folders without a `playlist-cover` file, as `(folder path, cover key)`;
  /// sent after `Done` (reading the songs' pictures must not delay the list), by the same scan.
  Mosaics {
    generation: u64,
    found: Vec<(String, String)>,
  },
  /// The scan of `generation` ended: its songs, or `None` when the folder could not be read,
  /// and the matcher for local rows of Spotify playlists, built over the songs by the scan itself.
  Done {
    generation: u64,
    songs: Option<Vec<TrackInfo>>,
    matcher: Option<Matcher>,
  },
}

/// A scan to run: which generation it is and the folder it reads.
pub(super) struct Job {
  generation: u64,
  root: PathBuf,
}

pub(super) struct Library {
  /// The newest scan's number; a running scan stops when it is no longer the newest.
  generation: Arc<AtomicU64>,
  /// The folder setting the list was last made from (`None` before the first look).
  folder: Option<Option<String>>,
  status: LocalStatus,
  /// "Use local files" was on at the last tick: switching it off ends a scan and empties the
  /// list once.
  active: bool,
  /// No tick has run with the switch on yet, since start or since it was last off: "Scan when
  /// spotagui starts" is about this first look only.
  launch: bool,
  view: Arc<CollectionView>,
  /// The folder pictures of the running scan, waiting for its `Done`.
  covers: Vec<(String, String)>,
  /// Resolves the local rows of Spotify playlists to the files of `view` (the `Publisher` takes it
  /// from [`Library::matcher`]).
  matcher: Matcher,
  /// "Play local songs" at the last tick: it only changes what the matcher resolves.
  playing: bool,
  /// Something changed since the last publish.
  dirty: bool,
  tx: UnboundedSender<Event>,
  home: Option<PathBuf>,
}

impl Library {
  pub(super) fn new(tx: UnboundedSender<Event>, home: Option<PathBuf>) -> Library {
    Library {
      generation: Arc::new(AtomicU64::new(0)),
      folder: None,
      status: LocalStatus::default(),
      active: false,
      launch: true,
      view: Arc::new(view_of(Vec::new())),
      covers: Vec::new(),
      matcher: Matcher::off(),
      playing: true,
      dirty: true,
      tx,
      home,
    }
  }

  /// Looks at the switches and the folder setting each tick. Off: nothing is read; a running scan
  /// stops (its generation is retired), the list empties and the matcher stops resolving rows.
  /// On: a first look at launch scans only when "Scan when spotagui starts" is on, a first look
  /// after the switch was turned on at runtime always scans, and a changed folder scans.
  pub(super) fn tick(&mut self, setting: Option<&str>, switches: LocalSwitches) {
    self.playing = switches.play_mixed;
    if !switches.enabled {
      self.launch = false;
      if self.active {
        self.active = false;
        self.switch_off();
      }
      return;
    }
    let setting = setting.map(str::trim).filter(|text| !text.is_empty());
    if self.active
      && self
        .folder
        .as_ref()
        .is_some_and(|held| held.as_deref() == setting)
    {
      return;
    }
    let first = !self.active;
    self.active = true;
    self.status.enabled = true;
    let setting = setting.map(str::to_owned);
    if first && std::mem::take(&mut self.launch) && !switches.scan_at_start {
      self.hold_unscanned(setting);
      return;
    }
    self.launch = false;
    if let Some(job) = self.begin(setting, true) {
      self.spawn(job);
    }
  }

  /// The switch went off: retire any scan, drop the list, the matcher and the folder held.
  fn switch_off(&mut self) {
    self.generation.fetch_add(1, Ordering::SeqCst);
    self.folder = None;
    self.view = Arc::new(view_of(Vec::new()));
    self.matcher = Matcher::off();
    self.status = LocalStatus {
      state: LocalState::NotScanned,
      ..LocalStatus::default()
    };
    self.dirty = true;
  }

  /// The folder is known but no scan was asked for ("Scan when spotagui starts" is off).
  fn hold_unscanned(&mut self, setting: Option<String>) {
    self.generation.fetch_add(1, Ordering::SeqCst);
    self.folder = Some(setting.clone());
    self.view = Arc::new(view_of(Vec::new()));
    self.status.tree = Arc::default();
    self.status.folder = setting.unwrap_or_default();
    self.status.songs = 0;
    self.status.state = LocalState::NotScanned;
    self.matcher = Matcher::empty(LocalWhy::NotScanned);
    self.dirty = true;
  }

  /// "Rescan": reads the same folder again; the old list stays on screen until the new one is in.
  /// Does nothing while the feature is off.
  pub(super) fn rescan(&mut self) {
    if !self.active {
      return;
    }
    let Some(setting) = self.folder.clone() else {
      return;
    };
    if let Some(job) = self.begin(setting, false) {
      self.spawn(job);
    }
  }

  /// Starts the bookkeeping of a scan of `setting`: a new generation (which drops every older
  /// scan's answer), the status, and, for another folder, an empty list. The job when there is a
  /// folder to read; an unset or relative folder is answered here.
  fn begin(&mut self, setting: Option<String>, clear: bool) -> Option<Job> {
    let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
    self.folder = Some(setting.clone());
    if clear {
      self.view = Arc::new(view_of(Vec::new()));
      self.status.tree = Arc::default();
    }
    self.covers.clear();
    self.dirty = true;
    self.status.folder = setting.clone().unwrap_or_default();
    self.status.songs = self.view.len();
    let Some(text) = setting else {
      self.status.state = LocalState::NoFolder;
      self.matcher = Matcher::empty(LocalWhy::NoFolder);
      return None;
    };
    let root = expand_home(&text, self.home.as_deref());
    if !root.is_absolute() {
      // A relative path would be read from wherever the program happens to run.
      self.status.state = LocalState::Missing;
      self.matcher = Matcher::empty(LocalWhy::Unreadable);
      return None;
    }
    self.status.state = LocalState::Scanning { done: 0, total: 0 };
    // Another folder has none of the old files; a rescan keeps matching against the old list
    // until the new one is in.
    self.matcher = if clear {
      Matcher::empty(LocalWhy::Waiting)
    } else {
      self.matcher.with_why(LocalWhy::Waiting)
    };
    Some(Job { generation, root })
  }

  /// Runs the scan on the blocking pool; it reports through the channel.
  fn spawn(&self, job: Job) {
    let tx = self.tx.clone();
    let current = Arc::clone(&self.generation);
    tokio::task::spawn_blocking(move || {
      let Job { generation, root } = job;
      let cancelled = || current.load(Ordering::SeqCst) != generation;
      let progress = |done: usize, total: usize| {
        let _ = tx.send(Event::Progress {
          generation,
          done,
          total,
        });
      };
      // A panic in the scan (a file that breaks a tag reader) must still end the scan: without
      // an answer the page would say "Scanning…" for ever.
      let songs = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        LocalSource::new(root.clone())
          .all_tracks(&cancelled, &progress)
          .map_err(|e| log::info!("[local] scan failed: {e:#}"))
          .ok()
      }))
      .unwrap_or_else(|_| {
        log::warn!("[local] scan panicked; the folder counts as unreadable");
        None
      });
      let mut mosaic_work = None;
      if let Some(songs) = songs.as_deref() {
        let found = folder_covers(&root, songs, &cancelled);
        let tree = url::Url::from_file_path(&root)
          .map(|uri| LocalTree::build(uri.as_str().trim_end_matches('/'), songs))
          .unwrap_or_default();
        mosaic_work = Some((
          tree,
          songs
            .iter()
            .map(|song| song.uri.clone().unwrap_or_default())
            .collect::<Vec<_>>(),
          found
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<std::collections::HashSet<_>>(),
        ));
        let _ = tx.send(Event::Covers { generation, found });
      }
      let matcher = songs.as_deref().map(Matcher::build);
      let _ = tx.send(Event::Done {
        generation,
        songs,
        matcher,
      });
      // The list is out; now the songs' pictures are read for the folders that have no file.
      if let Some((tree, uris, with_file)) = mosaic_work {
        let found = folder_mosaics(&tree, &uris, &with_file, &cancelled);
        if !cancelled() {
          let _ = tx.send(Event::Mosaics { generation, found });
        }
      }
    });
  }

  /// Takes a scan's report; one from a scan that is no longer the newest is dropped. Returns
  /// whether something changed.
  pub(super) fn on_event(&mut self, event: Event) -> bool {
    let current = self.generation.load(Ordering::SeqCst);
    match event {
      Event::Progress {
        generation,
        done,
        total,
      } => {
        if generation != current || !self.status.is_scanning() {
          return false;
        }
        self.status.state = LocalState::Scanning { done, total };
      }
      Event::Covers { generation, found } => {
        if generation == current {
          self.covers = found;
        }
        return false;
      }
      Event::Mosaics { generation, found } => {
        if generation != current || found.is_empty() || self.status.is_scanning() {
          return false;
        }
        // A copy of the tree with the mosaics in: the snapshot may still hold the old one.
        let mut tree = (*self.status.tree).clone();
        tree.set_mosaics(found);
        self.status.tree = Arc::new(tree);
      }
      Event::Done {
        generation,
        songs,
        matcher,
      } => {
        if generation != current {
          return false;
        }
        match songs {
          None => {
            self.view = Arc::new(view_of(Vec::new()));
            self.status.tree = Arc::default();
            self.status.state = LocalState::Missing;
            self.matcher = Matcher::empty(LocalWhy::Unreadable);
          }
          Some(songs) => {
            // The files go to the loudness measurer (it does nothing with Normalize volume off).
            crate::infra::audio::measure::library_scanned(
              self.root().unwrap_or_default(),
              songs
                .iter()
                .filter_map(|s| s.uri.as_deref())
                .filter_map(|u| crate::infra::local::file_uri_to_path(u).ok())
                .collect(),
            );
            self.matcher = matcher.unwrap_or_else(|| Matcher::build(&songs));
            self.status.state = if songs.is_empty() {
              LocalState::Empty
            } else {
              LocalState::Ready
            };
            self.status.tree = Arc::new(self.tree_of(&songs));
            self.view = Arc::new(view_of(songs));
          }
        }
        self.status.songs = self.view.len();
      }
    }
    self.dirty = true;
    true
  }

  /// The music folder the scan read (the setting, `~` expanded).
  fn root(&self) -> Option<PathBuf> {
    self
      .folder
      .as_ref()
      .and_then(|setting| setting.as_deref())
      .map(|text| expand_home(text, self.home.as_deref()))
  }

  /// The folders of `songs`, below the music folder the scan read (the setting, `~` expanded).
  /// Built once per scan, here, so the window never walks the list for it.
  fn tree_of(&mut self, songs: &[TrackInfo]) -> LocalTree {
    let uri = self
      .root()
      .and_then(|root| url::Url::from_file_path(root).ok());
    let mut tree = LocalTree::build(uri.as_ref().map_or("", url::Url::as_str), songs);
    tree.set_covers(std::mem::take(&mut self.covers));
    tree
  }

  /// What resolves a local row of a Spotify playlist to a file of the list.
  pub(super) fn matcher(&self) -> Matcher {
    self.matcher.with_playing(self.playing)
  }

  /// The music folder's songs as the Local files page lists them.
  pub(super) fn songs_view(&self) -> Arc<CollectionView> {
    Arc::clone(&self.view)
  }

  /// Puts the list and its state into the snapshot when they changed.
  pub(super) fn publish(&mut self, shared: &Shared) {
    if !std::mem::take(&mut self.dirty) {
      return;
    }
    let status = self.status.clone();
    let view = Arc::clone(&self.view);
    shared.update(move |snapshot| {
      snapshot.local = Arc::new(status);
      let mut collections: Collections = (*snapshot.collections).clone();
      collections.local = Some(view);
      snapshot.collections = Arc::new(collections);
    });
  }

  #[cfg(test)]
  fn status(&self) -> &LocalStatus {
    &self.status
  }

  #[cfg(test)]
  fn songs(&self) -> usize {
    self.view.len()
  }
}

/// The `playlist-cover` picture of each folder of `songs` below `root` that holds one, as
/// `(folder path in the tree, cover key)`. Reads the folders on the calling (blocking) thread.
fn folder_covers(
  root: &std::path::Path,
  songs: &[TrackInfo],
  cancelled: &dyn Fn() -> bool,
) -> Vec<(String, String)> {
  let Ok(root) = url::Url::from_file_path(root) else {
    return Vec::new();
  };
  let root = root.as_str().trim_end_matches('/');
  let tree = LocalTree::build(root, songs);
  let mut found = Vec::new();
  for path in tree.folders() {
    if cancelled() {
      break;
    }
    let dir = url::Url::parse(&format!("{root}/{path}"))
      .ok()
      .and_then(|uri| uri.to_file_path().ok());
    if let Some(key) = dir.and_then(|dir| folder_art::find_in(&dir)) {
      found.push((path.to_owned(), key));
    }
  }
  found
}

/// The mosaic of each folder of `tree` that has no `playlist-cover` file (`with_file`), from its
/// songs' pictures (`uris`: the list's file URIs). Reads tags on the calling (blocking) thread.
fn folder_mosaics(
  tree: &LocalTree,
  uris: &[String],
  with_file: &std::collections::HashSet<String>,
  cancelled: &dyn Fn() -> bool,
) -> Vec<(String, String)> {
  // A panic from a tag reader on a broken file ends the pick, not the runtime.
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    folder_mosaic::pick_all(tree, uris, &|path| with_file.contains(path), cancelled)
  }))
  .unwrap_or_default()
}

impl Drop for Library {
  /// A scan still running when the engine stops ends at its next file instead of holding the
  /// runtime's shutdown up.
  fn drop(&mut self) {
    self.generation.fetch_add(1, Ordering::SeqCst);
  }
}

/// The page's content for `songs`: each song's cover is addressed by its file URI.
fn view_of(mut songs: Vec<TrackInfo>) -> CollectionView {
  for song in &mut songs {
    if song.image_url.is_none() {
      song.image_url = song.uri.as_deref().and_then(local_cover_key);
    }
  }
  CollectionView {
    kind: Kind::Local,
    key: LOCAL_KEY.to_owned(),
    title: "Local files".to_owned(),
    total: songs.len() as u32,
    tracks: songs,
    ..CollectionView::default()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::sync::mpsc::unbounded_channel;

  fn on() -> LocalSwitches {
    LocalSwitches {
      enabled: true,
      ..LocalSwitches::default()
    }
  }

  fn library() -> Library {
    let (tx, _rx) = unbounded_channel();
    Library::new(tx, Some(PathBuf::from("/home/someone")))
  }

  fn song(name: &str) -> TrackInfo {
    TrackInfo {
      uri: Some(format!("file:///music/{name}.mp3")),
      name: name.to_owned(),
      is_local: true,
      ..crate::egui_ui::demo::track(name, "Artist", 1)
    }
  }

  #[test]
  fn an_unset_folder_says_so_and_a_relative_one_counts_as_missing() {
    let mut lib = library();
    assert!(lib.begin(None, true).is_none());
    assert_eq!(lib.status().state, LocalState::NoFolder);
    assert!(lib.begin(Some("Music".into()), true).is_none());
    assert_eq!(lib.status().state, LocalState::Missing);
    assert!(lib.begin(Some("/data/Music".into()), true).is_some());
    assert_eq!(
      lib.status().state,
      LocalState::Scanning { done: 0, total: 0 }
    );
  }

  #[test]
  fn a_scan_builds_the_folder_tree_once_below_the_music_folder_and_a_new_scan_replaces_it() {
    let mut lib = library();
    let job = lib.begin(Some("/music".into()), true).unwrap();
    assert!(lib.status().tree.below("").is_empty());
    let mut a = song("a");
    a.uri = Some("file:///music/Band/Album%201/a.mp3".into());
    let mut b = song("b");
    b.uri = Some("file:///music/b.mp3".into());
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: Some(vec![a, b]),
      matcher: None,
    });
    let tree = Arc::clone(&lib.status().tree);
    assert_eq!(tree.subs(""), ["Band"]);
    assert_eq!(tree.direct(""), [1]);
    assert_eq!(tree.direct("Band/Album%201"), [0]);
    // Another folder starts with none of the old one's folders.
    lib.begin(Some("/other".into()), true).unwrap();
    assert!(lib.status().tree.subs("").is_empty());
  }

  #[test]
  fn a_folder_change_drops_the_answer_of_the_older_scan() {
    let mut lib = library();
    let old = lib.begin(Some("/old".into()), true).unwrap();
    let new = lib.begin(Some("/new".into()), true).unwrap();
    assert_ne!(old.generation, new.generation);
    let stale = Event::Done {
      generation: old.generation,
      songs: Some(vec![song("old one")]),
      matcher: None,
    };
    assert!(!lib.on_event(stale));
    assert_eq!(lib.songs(), 0);
    assert!(matches!(lib.status().state, LocalState::Scanning { .. }));
    let fresh = Event::Done {
      generation: new.generation,
      songs: Some(vec![song("new one"), song("new two")]),
      matcher: None,
    };
    assert!(lib.on_event(fresh));
    assert_eq!(lib.songs(), 2);
    assert_eq!(lib.status().state, LocalState::Ready);
  }

  #[test]
  fn a_late_progress_report_of_an_older_scan_changes_nothing() {
    let mut lib = library();
    let old = lib.begin(Some("/old".into()), true).unwrap();
    let _new = lib.begin(Some("/new".into()), true).unwrap();
    let late = Event::Progress {
      generation: old.generation,
      done: 5,
      total: 9,
    };
    assert!(!lib.on_event(late));
    assert_eq!(
      lib.status().state,
      LocalState::Scanning { done: 0, total: 0 }
    );
  }

  #[test]
  fn a_rescan_keeps_the_list_on_screen_until_the_new_one_is_in() {
    let mut lib = library();
    let job = lib.begin(Some("/music".into()), true).unwrap();
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: Some(vec![song("a"), song("b")]),
      matcher: None,
    });
    let again = lib.begin(Some("/music".into()), false).unwrap();
    assert_eq!(lib.songs(), 2, "the old list stays while it reads again");
    assert!(lib.status().is_scanning());
    lib.on_event(Event::Done {
      generation: again.generation,
      songs: Some(Vec::new()),
      matcher: None,
    });
    assert_eq!(lib.songs(), 0);
    assert_eq!(lib.status().state, LocalState::Empty);
  }

  #[test]
  fn another_folder_empties_the_list_at_once() {
    let mut lib = library();
    let job = lib.begin(Some("/music".into()), true).unwrap();
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: Some(vec![song("a")]),
      matcher: None,
    });
    lib.begin(Some("/other".into()), true).unwrap();
    assert_eq!(lib.songs(), 0);
  }

  #[test]
  fn a_folder_that_cannot_be_read_is_missing_and_a_scan_of_nothing_is_empty() {
    let mut lib = library();
    let job = lib.begin(Some("/music".into()), true).unwrap();
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: None,
      matcher: None,
    });
    assert_eq!(lib.status().state, LocalState::Missing);
    let job = lib.begin(Some("/music".into()), false).unwrap();
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: Some(Vec::new()),
      matcher: None,
    });
    assert_eq!(lib.status().state, LocalState::Empty);
  }

  #[test]
  fn each_song_carries_its_cover_key_built_from_its_file_uri() {
    let view = view_of(vec![song("a b")]);
    assert_eq!(
      view.tracks[0].image_url.as_deref(),
      Some("localcover:file:///music/a b.mp3")
    );
    assert_eq!(view.kind, Kind::Local);
    assert_eq!(view.key, LOCAL_KEY);
    assert_eq!(view.total, 1);
  }

  #[test]
  fn a_typed_tilde_folder_reads_the_home_folder() {
    let mut lib = library();
    // `~/Music` under the injected home is absolute, so it is scanned, not rejected as relative.
    assert!(lib.begin(Some("~/Music".into()), true).is_some());
  }

  /// A real scan end to end: nested folders, an untagged file and a broken one, on the blocking
  /// pool of a real runtime.
  #[test]
  fn a_scan_over_nested_folders_lists_every_song_including_untagged_and_broken_ones() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("A/B")).unwrap();
    std::fs::write(dir.path().join("A/B/broken.mp3"), b"nope").unwrap();
    std::fs::write(dir.path().join("A/plain.flac"), b"nope").unwrap();
    std::fs::write(dir.path().join("note.txt"), b"not a song").unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap();
    rt.block_on(async {
      let (tx, mut rx) = unbounded_channel();
      let mut lib = Library::new(tx, None);
      lib.tick(Some(&dir.path().to_string_lossy()), on());
      loop {
        let event = rx.recv().await.unwrap();
        let done = matches!(event, Event::Done { .. });
        lib.on_event(event);
        if done {
          break;
        }
      }
      assert_eq!(lib.status().state, LocalState::Ready);
      assert_eq!(lib.songs(), 2);
    });
  }

  fn entry_of(song: &TrackInfo) -> String {
    crate::core::local_entry::build_uri(
      &crate::core::local_entry::join_artists(&song.artists),
      &song.album,
      &song.name,
      song.duration_ms,
    )
  }

  #[test]
  fn a_finished_scan_hands_out_a_matcher_that_finds_its_files_and_a_rescan_keeps_it_meanwhile() {
    let mut lib = library();
    let job = lib.begin(Some("/music".into()), true).unwrap();
    assert_eq!(
      lib.matcher().resolve("spotify:local:::a:1").why,
      LocalWhy::Waiting
    );
    let songs = vec![song("a"), song("b")];
    let entry = entry_of(&songs[1]);
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: Some(songs),
      matcher: None,
    });
    assert_eq!(
      lib.matcher().resolve(&entry).file.as_deref(),
      Some("file:///music/b.mp3")
    );
    // Read again: the old files still match, with the reason that it is being read.
    lib.begin(Some("/music".into()), false).unwrap();
    let during = lib.matcher().resolve(&entry);
    assert!(during.file.is_some());
    let unknown = lib.matcher().resolve("spotify:local:Some:One:Else:5");
    assert_eq!((unknown.file, unknown.why), (None, LocalWhy::Waiting));
  }

  #[test]
  fn another_folder_an_unset_one_and_an_unreadable_one_leave_no_file_and_say_why() {
    let mut lib = library();
    let job = lib.begin(Some("/music".into()), true).unwrap();
    let songs = vec![song("a")];
    let entry = entry_of(&songs[0]);
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: Some(songs),
      matcher: None,
    });
    let why = |lib: &Library| {
      let row = lib.matcher().resolve(&entry);
      (row.file, row.why)
    };
    lib.begin(Some("/other".into()), true).unwrap();
    assert_eq!(why(&lib), (None, LocalWhy::Waiting));
    lib.begin(None, true);
    assert_eq!(why(&lib), (None, LocalWhy::NoFolder));
    let job = lib.begin(Some("/gone".into()), true).unwrap();
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: None,
      matcher: None,
    });
    assert_eq!(why(&lib), (None, LocalWhy::Unreadable));
  }

  fn switches(enabled: bool, scan_at_start: bool) -> LocalSwitches {
    LocalSwitches {
      enabled,
      scan_at_start,
      ..LocalSwitches::default()
    }
  }

  /// A folder with one song file in it (unreadable as audio, which a scan lists by its name).
  fn folder_with_a_song() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.mp3"), b"nope").unwrap();
    dir
  }

  fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap()
  }

  /// Everything a scan reported, waiting up to a second for its end.
  async fn until_done(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Event>, lib: &mut Library) {
    loop {
      let event = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("the scan answers")
        .unwrap();
      let done = matches!(event, Event::Done { .. });
      lib.on_event(event);
      if done {
        return;
      }
    }
  }

  #[test]
  fn with_the_defaults_nothing_is_scanned_not_at_start_not_on_a_folder_change_not_on_rescan() {
    let dir = folder_with_a_song();
    let other = folder_with_a_song();
    runtime().block_on(async {
      let (tx, mut rx) = unbounded_channel();
      let mut lib = Library::new(tx, None);
      let off = LocalSwitches::default();
      assert!(!off.enabled, "the feature is off by default");
      lib.tick(Some(&dir.path().to_string_lossy()), off);
      lib.rescan();
      lib.tick(Some(&other.path().to_string_lossy()), off);
      lib.rescan();
      tokio::time::sleep(std::time::Duration::from_millis(200)).await;
      assert!(rx.try_recv().is_err(), "no scan ran, so nothing was read");
      assert_eq!(
        lib.generation.load(Ordering::SeqCst),
        0,
        "no scan was begun"
      );
      assert!(!lib.status().enabled);
      assert_eq!(lib.songs(), 0);
      assert!(lib.matcher().is_off());
      assert!(!lib.matcher().has_files());
    });
  }

  #[test]
  fn scan_at_start_off_reads_nothing_until_rescan_and_says_so_and_a_folder_change_scans() {
    let dir = folder_with_a_song();
    let other = folder_with_a_song();
    runtime().block_on(async {
      let (tx, mut rx) = unbounded_channel();
      let mut lib = Library::new(tx, None);
      let held = dir.path().to_string_lossy().into_owned();
      lib.tick(Some(&held), switches(true, false));
      lib.tick(Some(&held), switches(true, false));
      tokio::time::sleep(std::time::Duration::from_millis(200)).await;
      assert!(rx.try_recv().is_err(), "no walk at launch");
      assert_eq!(lib.status().state, LocalState::NotScanned);
      assert_eq!(lib.status().line(), "Not scanned yet");
      assert_eq!(
        lib.matcher().resolve("spotify:local:::a:1").why,
        LocalWhy::NotScanned
      );
      lib.rescan();
      until_done(&mut rx, &mut lib).await;
      assert_eq!(lib.status().state, LocalState::Ready);
      assert_eq!(lib.songs(), 1);
      // A changed folder scans too.
      lib.tick(Some(&other.path().to_string_lossy()), switches(true, false));
      until_done(&mut rx, &mut lib).await;
      assert_eq!(lib.status().state, LocalState::Ready);
    });
  }

  #[test]
  fn turning_the_feature_on_at_runtime_scans_at_once_whatever_scan_at_start_says() {
    let dir = folder_with_a_song();
    runtime().block_on(async {
      let (tx, mut rx) = unbounded_channel();
      let mut lib = Library::new(tx, None);
      let held = dir.path().to_string_lossy().into_owned();
      lib.tick(Some(&held), switches(false, false));
      lib.tick(Some(&held), switches(true, false));
      until_done(&mut rx, &mut lib).await;
      assert_eq!(lib.songs(), 1);
    });
  }

  #[test]
  fn turning_the_feature_off_stops_a_running_scan_empties_the_list_and_drops_its_answer() {
    let mut lib = library();
    let job = lib.begin(Some("/music".into()), true).unwrap();
    lib.active = true;
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: Some(vec![song("a")]),
      matcher: None,
    });
    assert_eq!(lib.songs(), 1);
    let running = lib.begin(Some("/music".into()), false).unwrap();
    lib.tick(Some("/music"), switches(false, true));
    assert_eq!(lib.songs(), 0, "the list is emptied");
    assert!(lib.matcher().is_off());
    assert!(!lib.status().enabled);
    assert!(
      !lib.on_event(Event::Done {
        generation: running.generation,
        songs: Some(vec![song("late")]),
        matcher: None,
      }),
      "the answer of the scan that was running is dropped"
    );
    assert_eq!(lib.songs(), 0);
  }

  #[test]
  fn play_local_songs_off_keeps_the_files_but_the_matcher_resolves_none_of_them() {
    let mut lib = library();
    let job = lib.begin(Some("/music".into()), true).unwrap();
    lib.active = true;
    let songs = vec![song("a")];
    let entry = entry_of(&songs[0]);
    lib.on_event(Event::Done {
      generation: job.generation,
      songs: Some(songs),
      matcher: None,
    });
    assert!(lib.matcher().has_files());
    lib.tick(
      Some("/music"),
      LocalSwitches {
        play_mixed: false,
        ..switches(true, true)
      },
    );
    let matcher = lib.matcher();
    assert!(!matcher.has_files(), "no mixed session can start");
    assert_eq!(matcher.resolve(&entry).why, LocalWhy::PlayingOff);
    assert_eq!(
      lib.songs(),
      1,
      "the Local files page still lists and plays them"
    );
  }

  /// Writes a 4x4 picture of `format` (the file's contents), for the cover tests.
  fn picture(path: &std::path::Path, format: image::ImageFormat) {
    let image =
      image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([9, 99, 199])));
    let mut out = Vec::new();
    image
      .write_to(&mut std::io::Cursor::new(&mut out), format)
      .unwrap();
    std::fs::write(path, out).unwrap();
  }

  /// A real scan finds each subfolder's own picture (any depth, odd names, no inheritance), picks
  /// the right one of several, and a rescan sees a replaced and a deleted file.
  #[test]
  fn a_scan_finds_folder_pictures_and_a_rescan_sees_a_replaced_and_a_deleted_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in [
      "Band/Live",
      "Bj\u{f6}rk 100% x",
      "Other/Live",
      "Plain",
      "Top",
    ] {
      std::fs::create_dir_all(root.join(folder)).unwrap();
      std::fs::write(root.join(folder).join("s.mp3"), b"nope").unwrap();
    }
    std::fs::write(root.join("loose.mp3"), b"nope").unwrap();
    picture(&root.join("playlist-cover.png"), image::ImageFormat::Png);
    picture(
      &root.join("Band/Live/Playlist-Cover.JPEG"),
      image::ImageFormat::Jpeg,
    );
    picture(
      &root.join("Bj\u{f6}rk 100% x/playlist-cover.jpg"),
      image::ImageFormat::Jpeg,
    );
    picture(
      &root.join("Bj\u{f6}rk 100% x/playlist-cover.png"),
      image::ImageFormat::Png,
    );
    picture(
      &root.join("Top/PLAYLIST-COVER.PNG"),
      image::ImageFormat::Png,
    );
    runtime().block_on(async {
      let (tx, mut rx) = unbounded_channel();
      let mut lib = Library::new(tx, None);
      lib.tick(Some(&root.to_string_lossy()), switches(true, true));
      until_done(&mut rx, &mut lib).await;
      let tree = Arc::clone(&lib.status().tree);
      let key = |path: &str| tree.cover(path).map(str::to_owned);
      assert!(key("Band/Live").unwrap().ends_with("Playlist-Cover.JPEG"));
      assert!(
        key("Bj%C3%B6rk%20100%25%20x")
          .unwrap()
          .ends_with("playlist-cover.png"),
        "png first"
      );
      assert!(key("Top").unwrap().ends_with("PLAYLIST-COVER.PNG"));
      assert_eq!(key("Band"), None, "not inherited from Band/Live");
      assert_eq!(key("Other/Live"), None, "same name elsewhere");
      assert_eq!(key("Plain"), None);
      assert_eq!(tree.cover(""), None, "the top level has no picture");
      // Replaced under the same name: another stamp, another key.
      let old = key("Top").unwrap();
      let path = root.join("Top/PLAYLIST-COVER.PNG");
      picture(&path, image::ImageFormat::Png);
      let later =
        std::fs::metadata(&path).unwrap().modified().unwrap() + std::time::Duration::from_secs(9);
      std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(later)
        .unwrap();
      std::fs::remove_file(root.join("Band/Live/Playlist-Cover.JPEG")).unwrap();
      picture(
        &root.join("Plain/playlist-cover.jpg"),
        image::ImageFormat::Jpeg,
      );
      lib.rescan();
      until_done(&mut rx, &mut lib).await;
      let tree = Arc::clone(&lib.status().tree);
      assert_ne!(tree.cover("Top").unwrap(), old);
      assert_eq!(tree.cover("Band/Live"), None, "deleted");
      assert!(tree.cover("Plain").is_some(), "added");
    });
  }

  /// A tiny WAV at `path`, with a PNG of one colour embedded when `colour` is given.
  fn song_file(path: &std::path::Path, colour: Option<[u8; 3]>) {
    use lofty::config::WriteOptions;
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::tag::{Tag, TagExt, TagType};
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&40u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    for half in [1u16, 1] {
      wav.extend_from_slice(&half.to_le_bytes());
    }
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&88200u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&4u32.to_le_bytes());
    wav.extend_from_slice(&[0; 4]);
    std::fs::write(path, wav).unwrap();
    if let Some(rgb) = colour {
      let mut png = Vec::new();
      image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(6, 6, image::Rgb(rgb)))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
      let mut tag = Tag::new(TagType::Id3v2);
      tag.push_picture(
        Picture::unchecked(png)
          .pic_type(PictureType::CoverFront)
          .mime_type(MimeType::Png)
          .build(),
      );
      tag.save_to_path(path, WriteOptions::default()).unwrap();
    }
  }

  /// The events of a scan up to and including its `Mosaics`, each handed to `lib`; the tree as it
  /// stood at `Done` is returned with the final one.
  async fn until_mosaics(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Event>,
    lib: &mut Library,
  ) -> (Arc<LocalTree>, Arc<LocalTree>) {
    let mut at_done = None;
    loop {
      let event = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
        .await
        .expect("the scan answers")
        .unwrap();
      let (done, mosaics) = (
        matches!(event, Event::Done { .. }),
        matches!(event, Event::Mosaics { .. }),
      );
      lib.on_event(event);
      if done {
        at_done = Some(Arc::clone(&lib.status().tree));
      }
      if mosaics {
        return (
          at_done.expect("Done came first"),
          Arc::clone(&lib.status().tree),
        );
      }
    }
  }

  /// A real scan publishes the list first, then the folders' mosaics from the songs' pictures:
  /// four different ones, one album's picture over the square, none for pictureless songs, a
  /// `playlist-cover` file winning, a parent using the songs below it, and a changed picture
  /// giving a new key after a rescan.
  #[test]
  fn a_scan_publishes_the_list_first_then_the_folders_mosaics_and_a_changed_picture_is_a_new_key() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in [
      "Four", "Album", "Bare", "Own", "Par/Sub1", "Par/Sub2", "A|B",
    ] {
      std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    for (n, rgb) in [[250, 0, 0], [0, 250, 0], [0, 0, 250], [250, 250, 0]]
      .into_iter()
      .enumerate()
    {
      song_file(&root.join(format!("Four/s{n}.wav")), Some(rgb));
    }
    for n in 0..3 {
      song_file(&root.join(format!("Album/s{n}.wav")), Some([7, 7, 70]));
    }
    song_file(&root.join("Bare/s.wav"), None);
    song_file(&root.join("Own/s.wav"), Some([1, 2, 3]));
    picture(
      &root.join("Own/playlist-cover.png"),
      image::ImageFormat::Png,
    );
    song_file(&root.join("Par/Sub1/a.wav"), Some([10, 0, 0]));
    song_file(&root.join("Par/Sub1/b.wav"), Some([10, 0, 0]));
    song_file(&root.join("Par/Sub2/a.wav"), Some([0, 10, 0]));
    song_file(&root.join("Par/Sub2/b.wav"), Some([0, 0, 10]));
    song_file(&root.join("Par/Sub2/c.wav"), Some([5, 5, 5]));
    song_file(&root.join("A|B/s.wav"), Some([99, 1, 1]));
    song_file(&root.join("top.wav"), Some([3, 3, 3]));
    runtime().block_on(async {
      let (tx, mut rx) = unbounded_channel();
      let mut lib = Library::new(tx, None);
      lib.tick(Some(&root.to_string_lossy()), switches(true, true));
      let (at_done, tree) = until_mosaics(&mut rx, &mut lib).await;
      assert_eq!(lib.songs(), 16, "the list was there");
      assert_eq!(
        at_done.cover("Four"),
        None,
        "the list came before the mosaics"
      );
      assert!(
        at_done.cover("Own").is_some(),
        "playlist-cover files come with the list"
      );
      let sources = |path: &str| {
        crate::egui_ui::cache::mosaic_sources(tree.cover(path).unwrap_or_else(|| panic!("{path}")))
          .unwrap()
      };
      let four = sources("Four");
      assert_eq!(
        four.iter().collect::<std::collections::HashSet<_>>().len(),
        4
      );
      let album = sources("Album");
      assert!(album.iter().all(|s| *s == album[0]));
      assert_eq!(tree.cover("Bare"), None);
      assert!(
        tree.cover("Own").unwrap().starts_with("foldercover:"),
        "the file wins"
      );
      assert_eq!(
        sources("Par")
          .iter()
          .collect::<std::collections::HashSet<_>>()
          .len(),
        4,
        "a parent takes the songs below it"
      );
      assert_eq!(tree.cover(""), None, "the top keeps its glyph");
      // `Url` leaves `|` as it is, so the folder's path has one; the sources must not.
      let bar = sources("A|B");
      assert!(
        bar.iter().all(|s| s.contains("A%7CB") && !s.contains('|')),
        "{bar:?}"
      );
      // Another picture in a song of `Album`, then a rescan: the key moves.
      let old = tree.cover("Album").unwrap().to_owned();
      song_file(&root.join("Album/s0.wav"), Some([200, 100, 0]));
      lib.rescan();
      let (_, again) = until_mosaics(&mut rx, &mut lib).await;
      assert_ne!(again.cover("Album").unwrap(), old);
    });
  }

  /// A mosaic answer of an older scan, or of a scan that is no longer the newest, changes nothing.
  #[test]
  fn a_mosaic_answer_of_an_older_scan_is_ignored() {
    let mut lib = library();
    let old = lib.begin(Some("/music".into()), true).unwrap();
    let new = lib.begin(Some("/music".into()), true).unwrap();
    let key = || vec![("F".to_owned(), "mosaic:a|b|c|d".to_owned())];
    lib.on_event(Event::Done {
      generation: new.generation,
      songs: Some(vec![TrackInfo {
        uri: Some("file:///music/F/a.mp3".into()),
        ..song("a")
      }]),
      matcher: None,
    });
    assert!(!lib.on_event(Event::Mosaics {
      generation: old.generation,
      found: key()
    }));
    assert_eq!(lib.status().tree.cover("F"), None);
    assert!(lib.on_event(Event::Mosaics {
      generation: new.generation,
      found: key()
    }));
    assert!(lib.status().tree.cover("F").is_some());
  }
}
