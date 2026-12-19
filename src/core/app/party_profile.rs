//! Who is in a party: the Spotify display name and profile picture each member shares. Why, in the
//! user's words: "Can we take the spotify account name + profile picture for the party?" The host
//! states its own and every guest's picture (`who`, `pic`, `members` with `pics`); a guest tells
//! the host its own once, in a `hello`. Everything from another member is read through
//! `party_plan::read_pic` and `clean_text`; the account id is never shared.

use super::party::MAX_MEMBERS;
use super::*;
use crate::core::party_plan;
use crate::infra::network::sync::PartyInfo;
use std::collections::HashMap;

/// The pictures and the host's name this party has learned.
#[derive(Default)]
pub(super) struct Profiles {
  /// The host's picture (a guest's view of it).
  host_pic: Option<String>,
  /// A picture by member name: a host keeps its guests' (from their `hello`), a guest the ones
  /// the host listed. Names are the only identity the relay gives, so two guests that share a
  /// name share a picture.
  pics: HashMap<String, String>,
  /// This guest's `hello` went out (it goes again after joining again, or when it was held back
  /// by a room where the relay passes no guest messages).
  hello_sent: bool,
}

impl App {
  /// The name this account shares, when Spotify has a display name for it (never the account id).
  pub(crate) fn party_account_name(&self) -> Option<String> {
    let user = self.user().as_ref()?;
    party_plan::shareable_name(user.display_name.as_deref(), &user.id)
  }

  /// The account's profile picture, when it is one this app shares.
  pub(crate) fn party_account_pic(&self) -> Option<String> {
    party_plan::read_pic(self.user().as_ref()?.image_url.as_deref()?)
  }

  /// The host's own profile, added to its state.
  pub(super) fn party_share_profile(&self, info: &mut PartyInfo) {
    info.who = self.party_account_name();
    info.pic = self.party_account_pic();
    let Some(session) = self.party_session() else {
      return;
    };
    let pics: Vec<String> = session
      .guests
      .iter()
      .take(MAX_MEMBERS)
      .map(|name| {
        self
          .party_seek
          .profiles
          .pics
          .get(&clean_text(name))
          .cloned()
          .unwrap_or_default()
      })
      .collect();
    info.pics = pics.iter().any(|pic| !pic.is_empty()).then_some(pics);
  }

  /// The pictures a window shows: the host's, and one slot per guest in the session's order.
  #[cfg_attr(not(feature = "spotagui"), allow(dead_code))]
  pub(crate) fn party_pics(&self) -> (Option<String>, Vec<Option<String>>) {
    let profiles = &self.party_seek.profiles;
    let guests = self.party_session().map_or_else(Vec::new, |session| {
      session
        .guests
        .iter()
        .map(|name| profiles.pics.get(&clean_text(name)).cloned())
        .collect()
    });
    (profiles.host_pic.clone(), guests)
  }

  /// A guest reads what the host says about itself and its guests: its name and picture and the
  /// pictures of the members. Called with the host's `party` object after the members are taken.
  pub(crate) fn party_take_profiles(&mut self, info: &PartyInfo) {
    if !self
      .party_session()
      .is_some_and(|session| session.role == PartyRole::Guest)
    {
      return;
    }
    let host_pic = info.pic.as_deref().and_then(party_plan::read_pic);
    let who = info
      .who
      .as_deref()
      .and_then(|who| party_plan::shareable_name(Some(who), ""));
    let mut pics = HashMap::new();
    if let (Some(members), Some(listed)) = (&info.members, &info.pics) {
      for (name, pic) in members.iter().take(MAX_MEMBERS).zip(listed) {
        if let Some(pic) = party_plan::read_pic(pic) {
          pics.insert(clean_text(name), pic);
        }
      }
    }
    let profiles = &mut self.party_seek.profiles;
    let changed = profiles.host_pic != host_pic || profiles.pics != pics;
    profiles.host_pic = host_pic;
    profiles.pics = pics;
    let named = who.filter(|who| {
      self
        .party_session()
        .is_some_and(|session| &session.host_name != who)
    });
    if changed || named.is_some() {
      if let Some(session) = self.party_session_mut() {
        if let Some(who) = named {
          session.host_name = who;
        }
      }
    }
  }

  /// Whether this guest should tell the host who it is now: the host understands it, the relay
  /// passes a guest's message (Everyone controls), the account has a picture to give, and it has
  /// not yet. A guest of Host controls tells nothing: the relay would drop it.
  pub(crate) fn party_wants_hello(&self) -> bool {
    let shared = self.party_session().is_some_and(|session| {
      session.role == PartyRole::Guest && session.control_mode == ControlMode::SharedControl
    });
    shared
      && self.party_seek.host_v >= PARTY_PROFILE_VERSION
      && !self.party_seek.profiles.hello_sent
      && self.party_account_pic().is_some()
  }

  pub(crate) fn party_hello_sent(&mut self) {
    self.party_seek.profiles.hello_sent = true;
  }

  /// A guest joined again: the host forgot its picture with the old connection.
  pub(crate) fn party_hello_again(&mut self) {
    self.party_seek.profiles.hello_sent = false;
  }

  /// The host reads a guest's `hello`: its picture, by the name the relay added. Only a name the
  /// host lists as a guest counts, so the pictures stay as few as the room.
  pub(crate) fn party_host_hello(&mut self, from: Option<&str>, info: &PartyInfo) {
    let Some(name) = from.map(clean_text).filter(|name| !name.is_empty()) else {
      return;
    };
    let listed = self.party_session().is_some_and(|session| {
      session.role == PartyRole::Host
        && session.guests.iter().any(|guest| clean_text(guest) == name)
    });
    let Some(pic) = info.pic.as_deref().and_then(party_plan::read_pic) else {
      return;
    };
    if !listed || self.party_seek.profiles.pics.get(&name) == Some(&pic) {
      return;
    }
    self.party_seek.profiles.pics.insert(name, pic);
    self.display_revisions.bump(DisplayDomain::Party);
  }

  /// A guest left: its picture goes unless another guest shares its name.
  pub(crate) fn party_guest_gone(&mut self, name: &str) {
    let name = clean_text(name);
    let shared = self
      .party_session()
      .is_some_and(|session| session.guests.iter().any(|guest| clean_text(guest) == name));
    if !shared && self.party_seek.profiles.pics.remove(&name).is_some() {
      self.display_revisions.bump(DisplayDomain::Party);
    }
  }
}

/// The version of the `party` object that carries profiles and understands `hello`.
pub(crate) const PARTY_PROFILE_VERSION: u8 = 2;

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::user_config::UserConfig;
  use crate::infra::network::sync::PartySession;
  use std::sync::mpsc::{channel, Receiver};
  use std::time::SystemTime;

  const PIC: &str = "https://i.scdn.co/image/ab6775700000ee85abc";

  fn app_in(role: PartyRole, mode: ControlMode) -> (App, Receiver<IoEvent>) {
    let (tx, rx) = channel();
    let mut app = App::new(tx, UserConfig::new(), Some(SystemTime::now()));
    app.set_party_session(Some(PartySession {
      role,
      code: "ABC123".to_string(),
      guests: vec!["Ana".to_string(), "Ben".to_string()],
      control_mode: mode,
      host_name: "Host".to_string(),
      host_state_at: None,
    }));
    (app, rx)
  }

  fn account(app: &mut App, name: Option<&str>, pic: Option<&str>) {
    *app.user_mut() = Some(UserInfo {
      id: "acct1".to_string(),
      display_name: name.map(str::to_string),
      country: None,
      image_url: pic.map(str::to_string),
    });
  }

  #[test]
  fn the_account_shares_its_display_name_but_never_the_account_id() {
    let (mut app, _rx) = app_in(PartyRole::Host, ControlMode::HostOnly);
    assert_eq!(app.party_account_name(), None);
    account(&mut app, Some("acct1"), None);
    assert_eq!(app.party_account_name(), None);
    account(&mut app, Some("Nia Okafor"), None);
    assert_eq!(app.party_account_name().as_deref(), Some("Nia Okafor"));
  }

  #[test]
  fn only_a_spotify_image_address_of_the_account_is_shared() {
    let (mut app, _rx) = app_in(PartyRole::Host, ControlMode::HostOnly);
    account(&mut app, None, Some("http://i.scdn.co/image/x"));
    assert_eq!(app.party_account_pic(), None);
    account(&mut app, None, Some(PIC));
    assert_eq!(app.party_account_pic().as_deref(), Some(PIC));
    let mut info = PartyInfo::default();
    app.party_share_profile(&mut info);
    assert_eq!(info.pic.as_deref(), Some(PIC));
    assert_eq!(info.who, None);
    assert_eq!(info.pics, None);
  }

  #[test]
  fn a_host_lists_the_pictures_its_guests_sent_in_the_order_of_its_guests() {
    let (mut app, _rx) = app_in(PartyRole::Host, ControlMode::SharedControl);
    let hello = |pic: &str| PartyInfo {
      v: 2,
      pic: Some(pic.to_string()),
      ..PartyInfo::default()
    };
    app.party_host_hello(Some("Ben"), &hello(PIC));
    // A hostile address, a stranger and a missing name change nothing.
    app.party_host_hello(Some("Ana"), &hello("https://i.scdn.co.evil.example/x"));
    app.party_host_hello(Some("Zed"), &hello(PIC));
    app.party_host_hello(None, &hello(PIC));
    let mut info = PartyInfo::default();
    app.party_share_profile(&mut info);
    assert_eq!(info.pics, Some(vec![String::new(), PIC.to_string()]));
    // Ben leaves: his picture goes with him.
    app
      .party_session_mut()
      .unwrap()
      .guests
      .retain(|g| g != "Ben");
    app.party_guest_gone("Ben");
    let mut info = PartyInfo::default();
    app.party_share_profile(&mut info);
    assert_eq!(info.pics, None);
  }

  #[test]
  fn a_guest_reads_the_hosts_profile_and_drops_every_hostile_address() {
    let (mut app, _rx) = app_in(PartyRole::Guest, ControlMode::HostOnly);
    app.party_take_profiles(&PartyInfo {
      v: 2,
      who: Some("  Nia\u{7} Okafor ".to_string()),
      pic: Some(PIC.to_string()),
      members: Some(vec!["Ana".to_string(), "Ben".to_string()]),
      pics: Some(vec!["http://i.scdn.co/x".to_string(), PIC.to_string()]),
      ..PartyInfo::default()
    });
    assert_eq!(app.party_session().unwrap().host_name, "Nia Okafor");
    assert_eq!(
      app.party_pics(),
      (Some(PIC.to_string()), vec![None, Some(PIC.to_string())])
    );
    // A hostile host picture and a name that is only blanks change nothing but the picture.
    app.party_take_profiles(&PartyInfo {
      v: 2,
      who: Some("   ".to_string()),
      pic: Some("https://evil.example/x".to_string()),
      ..PartyInfo::default()
    });
    assert_eq!(app.party_session().unwrap().host_name, "Nia Okafor");
    assert_eq!(app.party_pics().0, None);
  }

  #[test]
  fn a_guest_says_hello_once_and_only_where_the_relay_passes_it() {
    let (mut app, _rx) = app_in(PartyRole::Guest, ControlMode::HostOnly);
    account(&mut app, Some("Ana"), Some(PIC));
    app.party_note_host_version(2);
    assert!(
      !app.party_wants_hello(),
      "Host controls: the relay drops it"
    );
    app.party_session_mut().unwrap().control_mode = ControlMode::SharedControl;
    assert!(app.party_wants_hello());
    app.party_hello_sent();
    assert!(!app.party_wants_hello());
    app.party_hello_again();
    assert!(app.party_wants_hello());
    // An older host cannot read it, and an account without a picture has nothing to say.
    app.party_note_host_version(1);
    assert!(!app.party_wants_hello());
    app.party_note_host_version(2);
    account(&mut app, Some("Ana"), None);
    assert!(!app.party_wants_hello());
  }
}
