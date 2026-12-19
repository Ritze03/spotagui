//! Cover bytes: a disk hit, or a plain HTTPS GET from a Spotify image CDN stored on disk as the
//! bytes that came back. The request carries no credentials of any kind. Blocking: it runs on
//! the cover service's worker threads, never on the UI thread.

use super::disk::DiskLru;
use super::fnv1a;
use super::folder_art;
use super::local_art::{self, Miss};
use super::mosaic;
use reqwest::Url;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// A response larger than this is refused.
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// A URL that failed is not tried again for this long.
pub const RETRY_AFTER: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(15);

/// The Spotify image CDNs. The engine has no list of its own: it fetches whatever URL the
/// metadata carries, which is why this frontend checks before it sends anything.
const CDN_HOSTS: [&str; 7] = [
  "i.scdn.co",
  "mosaic.scdn.co",
  "image-cdn-ak.spotifycdn.com",
  "image-cdn-fa.spotifycdn.com",
  "seed-mix-image.spotifycdn.com",
  "daily-mix.scdn.co",
  "thisis-images.spotifycdn.com",
];

/// Spotify serves its generated covers (daylist, mixes, "This is", news) from hosts of its own
/// that change over time (`daily-mix.scdn.co`, `newjams-images.scdn.co`, `pickasso.spotifycdn.com`...):
/// any subdomain of the two image domains counts, which `i.scdn.co.evil.example` is not.
fn is_spotify_cdn(host: &str) -> bool {
  ["scdn.co", "spotifycdn.com"].iter().any(|domain| {
    host
      .strip_suffix(domain)
      .is_some_and(|rest| rest.ends_with('.'))
  })
}

/// Whether the cover cache would fetch this URL at all: a card holding one it refuses must be
/// treated like a card without a picture, so its playlist's mosaic shows instead of an empty tile.
pub fn fetchable(url: &str) -> bool {
  local_art::is_key(url) || folder_art::is_key(url) || Policy::spotify().check(url).is_some()
}

/// Which URLs may be fetched.
#[derive(Clone)]
pub struct Policy {
  hosts: Vec<String>,
  strict: bool,
}

impl Policy {
  /// HTTPS, the default port, no login in the URL, and a Spotify image host.
  pub fn spotify() -> Policy {
    Policy {
      hosts: CDN_HOSTS.iter().map(|h| (*h).to_owned()).collect(),
      strict: true,
    }
  }

  /// Plain HTTP to one host on any port, for tests with a local server. Production never builds it.
  #[cfg(test)]
  pub fn loopback_http(host: &str) -> Policy {
    Policy {
      hosts: vec![host.to_owned()],
      strict: false,
    }
  }

  fn check(&self, url: &str) -> Option<Url> {
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?;
    // A party member's profile picture can be a Facebook-linked one (`party_plan::read_pic`
    // accepts those two hosts and nothing else of a peer's).
    let allowed = self.hosts.iter().any(|h| h == host)
      || (self.strict && (is_spotify_cdn(host) || crate::core::party_plan::is_profile_host(host)));
    if !allowed {
      return None;
    }
    let strict_ok = url.scheme() == "https"
      && url.port().is_none()
      && url.username().is_empty()
      && url.password().is_none();
    (strict_ok || (!self.strict && url.scheme() == "http")).then_some(url)
  }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FetchError {
  /// The URL is not on the allow-list; nothing was sent.
  Refused,
  /// It failed recently; nothing was sent.
  BackedOff,
  Failed(String),
}

impl FetchError {
  /// What to tell a person: no debug spelling.
  pub fn plain(&self) -> String {
    match self {
      FetchError::Refused => "this picture cannot be fetched".to_owned(),
      FetchError::BackedOff => "it failed a moment ago, try again shortly".to_owned(),
      FetchError::Failed(why) => why.clone(),
    }
  }
}

#[derive(Default)]
struct Pending {
  inflight: HashSet<String>,
  failed: HashMap<String, Instant>,
}

pub struct Fetcher {
  disk: Arc<DiskLru>,
  policy: Policy,
  max_bytes: u64,
  retry_after: Duration,
  client: OnceLock<Result<reqwest::blocking::Client, String>>,
  /// Local songs known to have no embedded picture.
  local: local_art::Absent,
  pending: Mutex<Pending>,
  done: Condvar,
}

/// The file a cover is stored under: a stable hash of its URL.
fn file_name(url: &str) -> String {
  format!("{:016x}.img", fnv1a(url.as_bytes()))
}

impl Fetcher {
  pub fn new(disk: Arc<DiskLru>) -> Fetcher {
    Fetcher::with(disk, Policy::spotify(), MAX_BYTES, RETRY_AFTER)
  }

  pub fn with(
    disk: Arc<DiskLru>,
    policy: Policy,
    max_bytes: u64,
    retry_after: Duration,
  ) -> Fetcher {
    Fetcher {
      disk,
      policy,
      max_bytes,
      retry_after,
      client: OnceLock::new(),
      local: local_art::Absent::default(),
      pending: Mutex::default(),
      done: Condvar::new(),
    }
  }

  fn pending(&self) -> std::sync::MutexGuard<'_, Pending> {
    self.pending.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// The cover's bytes from disk, or fetched once (however many threads ask) and stored.
  pub fn bytes(&self, url: &str) -> Result<Vec<u8>, FetchError> {
    // A local song's picture is read from its tags every time, never stored (see `local_art`).
    if local_art::is_key(url) {
      return self.local(url);
    }
    // A folder's picture is read from its file the same way, never stored (see `folder_art`).
    if folder_art::is_key(url) {
      return self.folder(url);
    }
    // A mosaic key is made, not downloaded; its four sources go through this path themselves.
    let made = mosaic::sources(url);
    let parsed = match made {
      Some(_) => None,
      None => Some(self.policy.check(url).ok_or(FetchError::Refused)?),
    };
    let name = file_name(url);
    // A mosaic with a local picture in it is made again each time, never stored (see
    // `local_art`): the pictures are on disk already and a stored copy would go stale.
    let stored = !made
      .as_ref()
      .is_some_and(|sources| sources.iter().any(|source| local_art::is_key(source)));
    loop {
      if let Some(bytes) = stored.then(|| self.disk.get(&name)).flatten() {
        return Ok(bytes);
      }
      let mut pending = self.pending();
      if pending
        .failed
        .get(url)
        .is_some_and(|at| at.elapsed() < self.retry_after)
      {
        return Err(FetchError::BackedOff);
      }
      if pending.inflight.insert(url.to_owned()) {
        break;
      }
      // Another thread is fetching this URL: wait for it, then look at the disk again.
      while pending.inflight.contains(url) {
        pending = self
          .done
          .wait(pending)
          .unwrap_or_else(PoisonError::into_inner);
      }
    }
    let result = match (made, parsed) {
      (Some(sources), _) => self.compose(&sources),
      (None, Some(parsed)) => self.download(parsed),
      (None, None) => Err("no source".into()),
    };
    if let Some(bytes) = result.as_ref().ok().filter(|_| stored) {
      if let Err(e) = self.disk.put(&name, bytes) {
        log::warn!("[cache] could not store a cover: {e}");
      }
    }
    let mut pending = self.pending();
    pending.inflight.remove(url);
    if result.is_err() {
      pending.failed.insert(url.to_owned(), Instant::now());
    }
    self.done.notify_all();
    result.map_err(FetchError::Failed)
  }

  /// The picture embedded in a local song, read now on this worker thread. A song with none is a
  /// quiet miss the tag reader is not asked about again until the file changes; a file that
  /// cannot be seen is retried after the usual back-off.
  fn local(&self, key: &str) -> Result<Vec<u8>, FetchError> {
    if self
      .pending()
      .failed
      .get(key)
      .is_some_and(|at| at.elapsed() < self.retry_after)
    {
      return Err(FetchError::BackedOff);
    }
    self
      .local
      .read(key, self.max_bytes)
      .map_err(|miss| match miss {
        Miss::NoPicture => FetchError::Failed("this song has no embedded picture".into()),
        Miss::Unreadable => {
          self.pending().failed.insert(key.to_owned(), Instant::now());
          FetchError::Failed("the file cannot be read".into())
        }
      })
  }

  /// A subfolder's `playlist-cover` picture, read now on this worker thread. A refused or
  /// unreadable file is not asked about again until the back-off is over.
  fn folder(&self, key: &str) -> Result<Vec<u8>, FetchError> {
    if self
      .pending()
      .failed
      .get(key)
      .is_some_and(|at| at.elapsed() < self.retry_after)
    {
      return Err(FetchError::BackedOff);
    }
    folder_art::read(key, self.max_bytes).map_err(|miss| {
      self.pending().failed.insert(key.to_owned(), Instant::now());
      match miss {
        folder_art::Miss::Refused => FetchError::Refused,
        folder_art::Miss::Unreadable => FetchError::Failed("the picture cannot be read".into()),
      }
    })
  }

  /// The stored bytes of this URL cannot be decoded: drop them and do not fetch it again soon.
  pub fn reject(&self, url: &str) {
    self.disk.remove(&file_name(url));
    self.pending().failed.insert(url.to_owned(), Instant::now());
  }

  /// The mosaic of four covers: each one through [`Fetcher::bytes`] (disk first), then composed.
  fn compose(&self, sources: &[String; 4]) -> Result<Vec<u8>, String> {
    let mut tiles: Vec<Vec<u8>> = Vec::new();
    for (n, url) in sources.iter().enumerate() {
      match sources[..n].iter().position(|seen| seen == url) {
        Some(same) => tiles.push(tiles[same].clone()),
        None => tiles.push(self.bytes(url).map_err(|e| format!("{url}: {e:?}"))?),
      }
    }
    mosaic::compose(&[&tiles[0], &tiles[1], &tiles[2], &tiles[3]])
  }

  fn download(&self, url: Url) -> Result<Vec<u8>, String> {
    let client = self
      .client
      .get_or_init(|| {
        reqwest::blocking::Client::builder()
          .timeout(TIMEOUT)
          // A redirect could leave the allow-list.
          .redirect(reqwest::redirect::Policy::none())
          .user_agent("spotagui")
          .build()
          .map_err(|e| e.to_string())
      })
      .as_ref()
      .map_err(Clone::clone)?;
    let response = client.get(url).send().map_err(|e| e.to_string())?;
    if !response.status().is_success() {
      return Err(format!("status {}", response.status()));
    }
    if response
      .content_length()
      .is_some_and(|len| len > self.max_bytes)
    {
      return Err("the cover is too large".into());
    }
    let mut bytes = Vec::new();
    response
      .take(self.max_bytes + 1)
      .read_to_end(&mut bytes)
      .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > self.max_bytes {
      return Err("the cover is too large".into());
    }
    Ok(bytes)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::io::Write;
  use std::net::TcpListener;
  use std::sync::atomic::{AtomicUsize, Ordering};

  /// Answers `connections` requests, one at a time, with `status` and `body` after `delay`.
  fn serve(
    status: &'static str,
    body: Vec<u8>,
    connections: usize,
    delay: Duration,
  ) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&hits);
    std::thread::spawn(move || {
      for _ in 0..connections {
        let Ok((mut stream, _)) = listener.accept() else {
          return;
        };
        let mut seen = Vec::new();
        let mut chunk = [0u8; 512];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
          match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => seen.extend_from_slice(&chunk[..n]),
          }
        }
        counted.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(delay);
        let head = format!(
          "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
          body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&body);
      }
    });
    (base, hits)
  }

  fn fetcher(dir: &std::path::Path, max: u64) -> Fetcher {
    let disk = Arc::new(DiskLru::new(dir.to_path_buf(), 1 << 20));
    Fetcher::with(disk, Policy::loopback_http("127.0.0.1"), max, RETRY_AFTER)
  }

  #[test]
  fn a_folder_picture_is_read_from_its_file_refused_over_the_limit_and_never_stored() {
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let file = dir.path().join("playlist-cover.png");
    std::fs::write(&file, vec![7u8; 100]).unwrap();
    let key = super::folder_art::find_in(dir.path()).unwrap();
    assert!(fetchable(&key));
    assert_eq!(
      fetcher(cache.path(), 100).bytes(&key).unwrap(),
      vec![7u8; 100]
    );
    assert!(matches!(
      fetcher(cache.path(), 99).bytes(&key),
      Err(FetchError::Refused)
    ));
    // Another file name, or a plain `file:` URL, is refused by the policy as ever.
    let other = dir.path().join("cover.png");
    std::fs::write(&other, b"x").unwrap();
    let uri = url::Url::from_file_path(&other).unwrap();
    for bad in [format!("foldercover:1:{uri}"), uri.to_string()] {
      assert!(matches!(
        fetcher(cache.path(), MAX_BYTES).bytes(&bad),
        Err(FetchError::Refused)
      ));
    }
    assert_eq!(
      std::fs::read_dir(cache.path()).unwrap().count(),
      0,
      "nothing of it reaches the disk cache"
    );
  }

  #[test]
  fn a_local_cover_that_cannot_be_read_fails_in_plain_words_for_open_and_download_image() {
    let dir = tempfile::tempdir().unwrap();
    let key = format!("{}file:///no/such/song.mp3", super::local_art::PREFIX);
    let error = fetcher(dir.path(), MAX_BYTES).bytes(&key).unwrap_err();
    assert_eq!(error.plain(), "the file cannot be read");
    assert_eq!(
      FetchError::Refused.plain(),
      "this picture cannot be fetched"
    );
  }

  #[test]
  fn a_cover_is_fetched_once_then_served_from_disk_with_the_server_gone() {
    let dir = tempfile::tempdir().unwrap();
    let (base, hits) = serve("200 OK", b"cover bytes".to_vec(), 1, Duration::ZERO);
    let url = format!("{base}/image/abc");
    assert_eq!(
      fetcher(dir.path(), MAX_BYTES).bytes(&url).unwrap(),
      b"cover bytes"
    );
    // A new fetcher on the same folder: a restart, with nothing listening any more.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
      fetcher(dir.path(), MAX_BYTES).bytes(&url).unwrap(),
      b"cover bytes"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
  }

  #[test]
  fn a_url_outside_the_allow_list_or_not_https_is_refused_without_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let strict = Fetcher::new(Arc::new(DiskLru::new(dir.path().to_path_buf(), 1 << 20)));
    for url in [
      "https://example.com/a.jpg",
      "http://i.scdn.co/image/abc",
      "https://i.scdn.co:8443/image/abc",
      "https://user:pw@i.scdn.co/image/abc",
      "https://i.scdn.co.evil.example/image/abc",
      "https://evilscdn.co/image/abc",
      "file:///etc/passwd",
      "not a url",
    ] {
      assert_eq!(strict.bytes(url), Err(FetchError::Refused), "{url}");
    }
    assert!(strict.policy.check("https://i.scdn.co/image/abc").is_some());
    for url in [
      "https://daylist.spotifycdn.com/x",
      "https://newjams-images.scdn.co/image/x",
      "https://dailymix-images.scdn.co/v2/img/x",
    ] {
      assert!(fetchable(url), "{url}");
    }
    assert!(!fetchable("https://example.com/a.jpg"));
    // A Facebook-linked profile picture of a party member, and nothing else of Facebook's.
    for url in [
      "https://platform-lookaside.fbsbx.com/platform/profilepic/?asid=1",
      "https://scontent.xx.fbcdn.net/v/x.jpg",
    ] {
      assert!(fetchable(url), "{url}");
    }
    assert!(!fetchable("https://www.facebook.com/x.jpg"));
    assert!(!fetchable("https://fbcdn.net.evil.example/x.jpg"));
    assert!(strict
      .policy
      .check("https://image-cdn-ak.spotifycdn.com/image/x")
      .is_some());
  }

  #[test]
  fn an_oversized_body_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (base, _) = serve("200 OK", vec![7; 5000], 2, Duration::ZERO);
    let result = fetcher(dir.path(), 1000).bytes(&format!("{base}/big"));
    assert!(matches!(result, Err(FetchError::Failed(_))), "{result:?}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
  }

  #[test]
  fn concurrent_requests_for_one_url_make_one_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let (base, hits) = serve("200 OK", b"once".to_vec(), 8, Duration::from_millis(300));
    let fetcher = Arc::new(fetcher(dir.path(), MAX_BYTES));
    let url = format!("{base}/same");
    let threads: Vec<_> = (0..4)
      .map(|_| {
        let (fetcher, url) = (Arc::clone(&fetcher), url.clone());
        std::thread::spawn(move || fetcher.bytes(&url))
      })
      .collect();
    for thread in threads {
      assert_eq!(thread.join().unwrap().unwrap(), b"once");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);
  }

  #[test]
  fn a_failed_url_is_not_retried_within_the_back_off() {
    let dir = tempfile::tempdir().unwrap();
    let (base, hits) = serve("500 Internal Server Error", Vec::new(), 4, Duration::ZERO);
    let fetcher = fetcher(dir.path(), MAX_BYTES);
    let url = format!("{base}/broken");
    assert!(matches!(fetcher.bytes(&url), Err(FetchError::Failed(_))));
    assert_eq!(fetcher.bytes(&url), Err(FetchError::BackedOff));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
  }

  #[test]
  fn a_mosaic_is_composed_once_stored_and_found_again_without_its_sources() {
    let dir = tempfile::tempdir().unwrap();
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
      40,
      30,
      image::Rgb([9, 99, 199]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .unwrap();
    let (base, hits) = serve("200 OK", png, 4, Duration::ZERO);
    let key = mosaic::key(&["a", "b", "c", "d"].map(|n| format!("{base}/{n}")));
    let first = fetcher(dir.path(), MAX_BYTES);
    let made = first.bytes(&key).unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    // The four sources go, the server is gone: the stored mosaic is all there is.
    for n in ["a", "b", "c", "d"] {
      first.disk.remove(&file_name(&format!("{base}/{n}")));
    }
    let again = fetcher(dir.path(), MAX_BYTES).bytes(&key).unwrap();
    assert_eq!(made, again);
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    let decoded = image::load_from_memory(&again).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (640, 640));
  }

  #[cfg(feature = "local-files")]
  mod local {
    use super::*;
    use lofty::config::WriteOptions;
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::tag::{Tag, TagExt, TagType};

    /// A tiny WAV named `name` in `dir`, carrying `picture` in an ID3v2 tag when given.
    fn song(dir: &std::path::Path, name: &str, picture: Option<&[u8]>) -> String {
      let path = dir.join(name);
      let mut wav = b"RIFF".to_vec();
      wav.extend_from_slice(&(36u32 + 4).to_le_bytes());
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
      std::fs::write(&path, wav).unwrap();
      if let Some(picture) = picture {
        let mut tag = Tag::new(TagType::Id3v2);
        tag.push_picture(
          Picture::unchecked(picture.to_vec())
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Png)
            .build(),
        );
        tag.save_to_path(&path, WriteOptions::default()).unwrap();
      }
      format!(
        "{}{}",
        local_art::PREFIX,
        reqwest::Url::from_file_path(&path).unwrap()
      )
    }

    fn strict(dir: &std::path::Path) -> Fetcher {
      Fetcher::new(Arc::new(DiskLru::new(dir.to_path_buf(), 1 << 20)))
    }

    #[test]
    fn a_local_songs_picture_comes_from_its_tags_and_is_never_stored() {
      let songs = tempfile::tempdir().unwrap();
      let cache = tempfile::tempdir().unwrap();
      let picture = b"not really a picture, but the tag keeps any bytes".to_vec();
      let key = song(songs.path(), "caf\u{e9} one.wav", Some(&picture));
      let fetcher = strict(cache.path());
      assert_eq!(fetcher.bytes(&key).unwrap(), picture);
      assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
      assert!(fetchable(&key));
    }

    #[test]
    fn a_local_song_without_a_picture_or_a_missing_one_is_a_miss_and_a_plain_file_url_stays_refused(
    ) {
      let songs = tempfile::tempdir().unwrap();
      let cache = tempfile::tempdir().unwrap();
      let fetcher = strict(cache.path());
      let bare = song(songs.path(), "bare.wav", None);
      assert!(matches!(fetcher.bytes(&bare), Err(FetchError::Failed(_))));
      let gone = bare.replace("bare.wav", "gone.wav");
      assert!(matches!(fetcher.bytes(&gone), Err(FetchError::Failed(_))));
      assert_eq!(fetcher.bytes(&gone), Err(FetchError::BackedOff));
      let plain = bare.strip_prefix(local_art::PREFIX).unwrap();
      assert_eq!(fetcher.bytes(plain), Err(FetchError::Refused));
      assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_mosaic_of_local_pictures_is_composed_each_time_and_never_stored_or_read_from_disk() {
      let songs = tempfile::tempdir().unwrap();
      let cache = tempfile::tempdir().unwrap();
      let png = |rgb: [u8; 3]| {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(6, 6, image::Rgb(rgb)))
          .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
          .unwrap();
        out
      };
      let keys: Vec<String> = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [9, 9, 9]]
        .iter()
        .enumerate()
        .map(|(n, rgb)| {
          let plain = song(songs.path(), &format!("a|{n}.wav"), Some(&png(*rgb)));
          let uri = plain.strip_prefix(local_art::PREFIX).unwrap().to_owned();
          local_art::print_key(&uri, n as u64)
        })
        .collect();
      let key = mosaic::key(&[0, 1, 2, 3].map(|n| keys[n].clone()));
      assert_eq!(mosaic::sources(&key).unwrap().to_vec(), keys);
      let fetcher = strict(cache.path());
      let made = fetcher.bytes(&key).unwrap();
      let decoded = image::load_from_memory(&made).unwrap();
      assert_eq!((decoded.width(), decoded.height()), (640, 640));
      assert_eq!(std::fs::read_dir(cache.path()).unwrap().count(), 0);
      // Planted bytes under the key's name are not read: the key is made again from the files.
      fetcher.disk.put(&file_name(&key), b"stale").unwrap();
      assert_eq!(fetcher.bytes(&key).unwrap(), made);
      // A source deleted since the scan fails quietly, then backs off.
      std::fs::remove_file(songs.path().join("a|1.wav")).unwrap();
      assert!(matches!(fetcher.bytes(&key), Err(FetchError::Failed(_))));
      assert_eq!(fetcher.bytes(&key), Err(FetchError::BackedOff));
    }

    #[test]
    fn a_mosaic_of_local_sources_does_not_panic() {
      let songs = tempfile::tempdir().unwrap();
      let cache = tempfile::tempdir().unwrap();
      let bare = song(songs.path(), "bare.wav", None);
      let key = mosaic::key(&[(); 4].map(|()| bare.clone()));
      assert!(matches!(
        strict(cache.path()).bytes(&key),
        Err(FetchError::Failed(_))
      ));
    }
  }
}
