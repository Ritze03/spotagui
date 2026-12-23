//! The keyboard map: the one table that says which key asks for which command. The handler
//! ([`poll`]) and the cheat sheet both read it, so a key that works is a key that is listed.
//! The mock's keys that have a target today are here, with its case rules: the letters `n` `p`
//! `q` `h` `d` `b` take either case, `f` is Like (and, on the lyrics page, "resume following")
//! while `F` always likes. Mini mode has no target yet.
//!
//! No key fires while a text field has the keyboard (the omnibox, a filter, the playlist name,
//! the Soloist key); the field handles its own keys, Escape included. `Ctrl+K` is the one
//! exception: the mock's "Search (anywhere)".

use crate::core::action::Action;
use crate::egui_ui::settings::Colouring;
use eframe::egui::{Context, Event, Key, Modifiers};

/// What a key or an omnibox command asks for. The first group is an engine `Action`
/// ([`Cmd::action`]); the others change the window and are run by the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
  PlayPause,
  Next,
  Previous,
  SeekBack,
  SeekForward,
  VolumeUp,
  VolumeDown,
  Like,
  /// Plain `f`: resumes following on the lyrics page, likes anywhere else (the mock's handler).
  LikeOrFollow,
  /// Open the lyrics page.
  Lyrics,
  /// Open the visualizer page.
  Visualizer,
  /// Switch the visualizer between Bars and Glow.
  VizStyle,
  /// Switch the glow to the next style (Smooth, Reactive, Static): a command-box entry only.
  GlowStyle,
  /// Start or end the fullscreen ambient view.
  Fullscreen,
  /// Open the party page.
  Party,
  /// Open the party page and host a party.
  HostParty,
  /// Open the party page with the code field focused.
  JoinParty,
  /// Leave (or end) the party.
  LeaveParty,
  Shuffle,
  Repeat,
  ClearQueue,
  /// Focus the search and command box.
  FocusSearch,
  /// Focus the open page's filter field.
  FocusFilter,
  ShowQueue,
  ShowHistory,
  /// Open or close the device popup.
  Devices,
  /// Open or close the cheat sheet.
  Cheat,
  /// Open or close the Preferences sheet.
  Preferences,
  /// Escape: back one page when nothing else is open to close.
  Escape,
  Home,
  Library,
  LikedSongs,
  GoBack,
  GoForward,
  Colour(Colouring),
}

impl Cmd {
  /// The engine action this command is, if it is one.
  pub fn action(self) -> Option<Action> {
    Some(match self {
      Cmd::PlayPause => Action::TogglePlayback,
      Cmd::Next => Action::NextTrack,
      Cmd::Previous => Action::PreviousTrack,
      Cmd::SeekBack => Action::SeekBackward,
      Cmd::SeekForward => Action::SeekForward,
      Cmd::VolumeUp => Action::VolumeUp,
      Cmd::VolumeDown => Action::VolumeDown,
      Cmd::Like => Action::ToggleSaveCurrentItem,
      Cmd::Shuffle => Action::ToggleShuffle,
      Cmd::Repeat => Action::CycleRepeat,
      Cmd::ClearQueue => Action::ClearQueue,
      Cmd::LeaveParty => Action::LeaveParty,
      _ => return None,
    })
  }
}

/// One key (with its modifiers) and the command it asks for.
#[derive(Debug, Clone, Copy)]
pub struct Bind {
  pub key: Key,
  pub mods: Modifiers,
  pub cmd: Cmd,
  /// Fires while a text field has the keyboard too.
  pub anywhere: bool,
  /// Shift must not be held (egui matches a key with an extra Shift otherwise): `n` is not `N`.
  pub no_shift: bool,
  /// A key held down must not fire it again: only the press counts (toggles and one-shots).
  /// Volume and seek keep repeating.
  pub no_repeat: bool,
}

/// A key that fires with or without Shift (`?`, `+`, Space, Escape).
const fn bind(key: Key, cmd: Cmd) -> Bind {
  Bind {
    key,
    mods: Modifiers::NONE,
    cmd,
    anywhere: false,
    no_shift: false,
    no_repeat: true,
  }
}

/// The same key, firing again while it is held (volume, seek).
const fn repeats(bind: Bind) -> Bind {
  Bind {
    no_repeat: false,
    ..bind
  }
}

/// A lower-case key that is another key with Shift (`f` is not `F`, `,` is not `<`).
const fn plain(key: Key, cmd: Cmd) -> Bind {
  Bind {
    key,
    mods: Modifiers::NONE,
    cmd,
    anywhere: false,
    no_shift: true,
    no_repeat: true,
  }
}

/// A capital: the key with Shift held (`F` always likes, plain `f` may resume the lyrics).
const fn shifted(key: Key, cmd: Cmd) -> Bind {
  Bind {
    key,
    mods: Modifiers::SHIFT,
    cmd,
    anywhere: false,
    no_shift: false,
    no_repeat: true,
  }
}

const fn ctrl(key: Key, cmd: Cmd, anywhere: bool) -> Bind {
  Bind {
    key,
    mods: Modifiers::COMMAND,
    cmd,
    anywhere,
    no_shift: false,
    no_repeat: true,
  }
}

/// One row of the cheat sheet: what it does, how it is written, and the keys behind it (none for
/// a gesture such as the middle click).
#[derive(Debug)]
pub struct Entry {
  pub what: &'static str,
  pub chips: &'static [&'static str],
  pub binds: &'static [Bind],
}

/// The mock's `KEYS`, in its order, limited to what exists today.
pub const ENTRIES: &[Entry] = &[
  Entry {
    what: "Play / pause",
    chips: &["Space"],
    binds: &[bind(Key::Space, Cmd::PlayPause)],
  },
  Entry {
    what: "Next track",
    chips: &["n"],
    binds: &[bind(Key::N, Cmd::Next)],
  },
  Entry {
    what: "Previous track",
    chips: &["p"],
    binds: &[bind(Key::P, Cmd::Previous)],
  },
  Entry {
    what: "Volume up / down",
    chips: &["+", "-"],
    binds: &[
      repeats(bind(Key::Plus, Cmd::VolumeUp)),
      repeats(bind(Key::Equals, Cmd::VolumeUp)),
      repeats(bind(Key::Minus, Cmd::VolumeDown)),
    ],
  },
  Entry {
    what: "Seek back / forward",
    chips: &["<", ">"],
    binds: &[
      repeats(plain(Key::Comma, Cmd::SeekBack)),
      repeats(plain(Key::Period, Cmd::SeekForward)),
    ],
  },
  Entry {
    what: "Search",
    chips: &["/"],
    binds: &[bind(Key::Slash, Cmd::FocusSearch)],
  },
  Entry {
    what: "Search (anywhere)",
    chips: &["Ctrl", "K"],
    binds: &[ctrl(Key::K, Cmd::FocusSearch, true)],
  },
  Entry {
    what: "Like",
    chips: &["F"],
    binds: &[plain(Key::F, Cmd::LikeOrFollow), shifted(Key::F, Cmd::Like)],
  },
  Entry {
    what: "Lyrics: resume following",
    chips: &["f"],
    binds: &[],
  },
  Entry {
    what: "Show queue",
    chips: &["Q"],
    binds: &[bind(Key::Q, Cmd::ShowQueue)],
  },
  Entry {
    what: "Show history",
    chips: &["H"],
    binds: &[bind(Key::H, Cmd::ShowHistory)],
  },
  Entry {
    what: "Add a track to the queue",
    chips: &["Middle click"],
    binds: &[],
  },
  Entry {
    what: "Devices",
    chips: &["d"],
    binds: &[bind(Key::D, Cmd::Devices)],
  },
  Entry {
    what: "Lyrics",
    chips: &["B"],
    binds: &[bind(Key::B, Cmd::Lyrics)],
  },
  Entry {
    what: "Visualizer",
    chips: &["v"],
    binds: &[plain(Key::V, Cmd::Visualizer)],
  },
  Entry {
    what: "Switch visualizer style",
    chips: &["V"],
    binds: &[shifted(Key::V, Cmd::VizStyle)],
  },
  Entry {
    what: "Fullscreen view",
    chips: &["A"],
    binds: &[bind(Key::A, Cmd::Fullscreen)],
  },
  Entry {
    what: "Party",
    chips: &["Ctrl", "P"],
    binds: &[ctrl(Key::P, Cmd::Party, false)],
  },
  Entry {
    what: "Help",
    chips: &["?"],
    binds: &[bind(Key::Questionmark, Cmd::Cheat)],
  },
  Entry {
    what: "Back / close",
    chips: &["Esc"],
    binds: &[bind(Key::Escape, Cmd::Escape)],
  },
  Entry {
    what: "Filter in playlist",
    chips: &["Ctrl", "F"],
    binds: &[ctrl(Key::F, Cmd::FocusFilter, false)],
  },
  // The list keys are read by the lists themselves while the pointer is over them
  // (`widgets::select::select_all_pressed`, `widgets::clip::pressed`; the page keys by
  // `pagescroll::take_keys`), so they have no `Bind`.
  Entry {
    what: "Scroll a page up / down",
    chips: &["PgUp", "PgDn"],
    binds: &[],
  },
  Entry {
    what: "Jump to the top / bottom",
    chips: &["Home", "End"],
    binds: &[],
  },
  Entry {
    what: "Select all tracks",
    chips: &["Ctrl", "A"],
    binds: &[],
  },
  Entry {
    what: "Remove selected tracks",
    chips: &["Del"],
    binds: &[],
  },
  Entry {
    what: "Copy selected tracks",
    chips: &["Ctrl", "C"],
    binds: &[],
  },
  Entry {
    what: "Cut selected tracks",
    chips: &["Ctrl", "X"],
    binds: &[],
  },
  Entry {
    what: "Paste tracks into a playlist",
    chips: &["Ctrl", "V"],
    binds: &[],
  },
];

/// The characters that ask for a command whatever key types them: `<` and `>` are Shift+`,` and
/// Shift+`.` on a US board and their own key on an ISO one (it arrives as `IntlBackslash`).
const TEXT_BINDS: &[(&str, Cmd)] = &[("<", Cmd::SeekBack), (">", Cmd::SeekForward)];

/// The commands whose keys went down this frame. `was_typing` says a text field had the keyboard
/// when the last frame ended. The keys are taken out of the input, so a
/// widget that holds the focus does not also act on them; Escape is only read, because the
/// popups and pages that Escape closes read it themselves (the shell lets Escape go back only
/// when none of them is open).
pub fn poll(ctx: &Context, was_typing: bool) -> Vec<Cmd> {
  // egui drops the focus of a field at the start of the frame an Escape arrives in, so the
  // answer of the frame before counts too.
  let typing = was_typing || ctx.text_edit_focused();
  ctx.input_mut(|input| {
    let mut asked = Vec::new();
    for bind in ENTRIES.iter().flat_map(|entry| entry.binds) {
      if typing && !bind.anywhere {
        continue;
      }
      let asks = |event: &Event| {
        matches!(event, Event::Key { key, pressed: true, repeat, modifiers, .. }
        if *key == bind.key
          && !(bind.no_repeat && *repeat)
          // egui's own matching ignores an extra Alt: Alt+N is another program's key, not `n`.
          && (!modifiers.alt || bind.mods.alt)
          && if bind.no_shift {
            modifiers.is_none()
          } else {
            modifiers.matches_logically(bind.mods)
          })
      };
      let down = input.events.iter().any(asks);
      if down && bind.key != Key::Escape {
        input.events.retain(|event| !asks(event));
      }
      if down {
        asked.push(bind.cmd);
      }
    }
    // Alt alone is another program's key here too; with Ctrl it is AltGr, which types.
    let alt = input.modifiers.alt && !input.modifiers.ctrl;
    if !typing && !alt {
      for event in &input.events {
        if let Event::Text(text) = event {
          let found = TEXT_BINDS.iter().find(|(typed, _)| typed == text);
          asked.extend(found.map(|(_, cmd)| *cmd));
        }
      }
    }
    if asked.iter().any(|cmd| *cmd != Cmd::Escape) {
      // The typed character of a key that was taken must not land in the field it focuses.
      input
        .events
        .retain(|event| !matches!(event, Event::Text(_)));
    }
    asked
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use eframe::egui::{self, vec2, Pos2, Rect};

  fn press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
      key,
      physical_key: Some(key),
      pressed: true,
      repeat: false,
      modifiers,
    }
  }

  /// One frame of a real context with `events`; returns what `poll` found. `widgets` runs inside
  /// the frame before the poll, as the window's other regions would have.
  fn frame(ctx: &Context, events: Vec<Event>, widgets: impl FnOnce(&mut egui::Ui)) -> Vec<Cmd> {
    let mut asked = Vec::new();
    let was_typing = ctx.text_edit_focused();
    // A press of a key egui still holds down from an earlier frame would arrive as a repeat: a
    // real keyboard releases first.
    let events: Vec<Event> = events
      .into_iter()
      .flat_map(|event| match event {
        Event::Key {
          key,
          physical_key,
          pressed: true,
          repeat: false,
          modifiers,
        } => vec![
          Event::Key {
            key,
            physical_key,
            pressed: false,
            repeat: false,
            modifiers,
          },
          event,
        ],
        other => vec![other],
      })
      .collect();
    let input = egui::RawInput {
      screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
      events,
      ..Default::default()
    };
    let mut widgets = Some(widgets);
    let mut output = ctx.run_ui(input, |ui| {
      // The map runs first, as in the window.
      asked = poll(ui.ctx(), was_typing);
      if let Some(widgets) = widgets.take() {
        widgets(ui);
      }
    });
    output.textures_delta.clear();
    asked
  }

  #[test]
  fn the_space_key_reaches_the_play_pause_command_through_a_real_context() {
    // The earlier headless test saw no toggle from Space; this is the same event, delivered
    // as egui's own input, so the key map is not at fault.
    let ctx = Context::default();
    let asked = frame(&ctx, vec![press(Key::Space, Modifiers::NONE)], |_| {});
    assert_eq!(asked, vec![Cmd::PlayPause]);
    assert_eq!(Cmd::PlayPause.action(), Some(Action::TogglePlayback));
  }

  #[test]
  fn space_still_plays_while_a_button_or_slider_holds_the_focus() {
    // `egui_wants_keyboard_input` is true for any focused widget, not only a text field, so
    // gating on it would have swallowed Space after a click.
    let ctx = Context::default();
    let mut button = None;
    frame(&ctx, vec![], |ui| {
      button = Some(ui.button("x").id);
    });
    ctx.memory_mut(|memory| memory.request_focus(button.unwrap()));
    frame(&ctx, vec![], |ui| {
      let _ = ui.button("x");
    });
    assert!(ctx.egui_wants_keyboard_input());
    assert!(!ctx.text_edit_focused());
    let asked = frame(&ctx, vec![press(Key::Space, Modifiers::NONE)], |ui| {
      let _ = ui.button("x");
    });
    assert_eq!(asked, vec![Cmd::PlayPause]);
  }

  #[test]
  fn a_key_with_alt_is_not_the_plain_shortcut_and_is_left_for_others() {
    for entry in ENTRIES {
      for bind in entry.binds {
        let ctx = Context::default();
        let mut left = false;
        let asked = frame(
          &ctx,
          vec![press(bind.key, bind.mods | Modifiers::ALT)],
          |ui| {
            left = ui.input(|input| input.key_pressed(bind.key));
          },
        );
        assert!(asked.is_empty(), "Alt with {}: {asked:?}", entry.what);
        assert!(left, "Alt with {}: taken", entry.what);
      }
    }
  }

  #[test]
  fn the_key_is_taken_so_a_focused_button_does_not_also_click() {
    let ctx = Context::default();
    let mut id = None;
    frame(&ctx, vec![], |ui| id = Some(ui.button("x").id));
    ctx.memory_mut(|memory| memory.request_focus(id.unwrap()));
    frame(&ctx, vec![], |ui| {
      let _ = ui.button("x");
    });
    let mut clicked = false;
    let input = egui::RawInput {
      screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
      events: vec![press(Key::Space, Modifiers::NONE)],
      ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
      // The map runs first, as it does in the window.
      poll(ui.ctx(), false);
      clicked = ui.button("x").clicked();
    });
    output.textures_delta.clear();
    assert!(!clicked);
  }

  #[test]
  fn no_key_fires_while_a_text_field_has_the_keyboard_except_the_anywhere_search() {
    let ctx = Context::default();
    let mut text = String::new();
    let mut id = None;
    frame(&ctx, vec![], |ui| {
      id = Some(ui.text_edit_singleline(&mut text).id);
    });
    ctx.memory_mut(|memory| memory.request_focus(id.unwrap()));
    frame(&ctx, vec![], |ui| {
      ui.text_edit_singleline(&mut text);
    });
    assert!(ctx.text_edit_focused());
    for entry in ENTRIES {
      for bind in entry.binds {
        // An earlier key (Escape) may have let the field go.
        ctx.memory_mut(|memory| memory.request_focus(id.unwrap()));
        frame(&ctx, vec![], |ui| {
          ui.text_edit_singleline(&mut text);
        });
        let asked = frame(&ctx, vec![press(bind.key, bind.mods)], |ui| {
          ui.text_edit_singleline(&mut text);
        });
        assert_eq!(
          asked.contains(&bind.cmd),
          bind.anywhere,
          "{:?} while typing",
          bind.key
        );
      }
    }
  }

  #[test]
  fn a_taken_key_drops_its_typed_character_but_escape_leaves_the_input_alone() {
    let ctx = Context::default();
    let mut seen_text = true;
    let input = egui::RawInput {
      screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
      events: vec![press(Key::Slash, Modifiers::NONE), Event::Text("/".into())],
      ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
      assert_eq!(poll(ui.ctx(), false), vec![Cmd::FocusSearch]);
      seen_text = ui.input(|input| input.events.iter().any(|e| matches!(e, Event::Text(_))));
    });
    output.textures_delta.clear();
    assert!(!seen_text);
    // Escape is read, not taken: whatever it closes reads it too.
    let mut pressed_later = false;
    let input = egui::RawInput {
      screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
      events: vec![press(Key::Escape, Modifiers::NONE)],
      ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
      assert_eq!(poll(ui.ctx(), false), vec![Cmd::Escape]);
      pressed_later = ui.input(|input| input.key_pressed(Key::Escape));
    });
    output.textures_delta.clear();
    assert!(pressed_later);
  }

  #[test]
  fn a_held_key_fires_a_toggle_once_but_keeps_repeating_volume_and_seek() {
    let ctx = Context::default();
    let held = |key| Event::Key {
      key,
      physical_key: Some(key),
      pressed: true,
      repeat: true,
      modifiers: Modifiers::NONE,
    };
    // The press fires; the repeats of the held key do not.
    assert_eq!(
      frame(&ctx, vec![press(Key::A, Modifiers::NONE)], |_| {}),
      vec![Cmd::Fullscreen]
    );
    assert!(frame(&ctx, vec![held(Key::A)], |_| {}).is_empty());
    frame(&ctx, vec![press(Key::Space, Modifiers::NONE)], |_| {});
    assert!(frame(&ctx, vec![held(Key::Space)], |_| {}).is_empty());
    // Volume and seek go on while the key is held.
    frame(&ctx, vec![press(Key::Minus, Modifiers::NONE)], |_| {});
    assert_eq!(
      frame(&ctx, vec![held(Key::Minus)], |_| {}),
      vec![Cmd::VolumeDown]
    );
    frame(&ctx, vec![press(Key::Period, Modifiers::NONE)], |_| {});
    assert_eq!(
      frame(&ctx, vec![held(Key::Period)], |_| {}),
      vec![Cmd::SeekForward]
    );
  }

  #[test]
  fn ctrl_modified_keys_are_not_the_plain_ones() {
    let ctx = Context::default();
    let ctrl = Modifiers::COMMAND;
    assert_eq!(
      frame(&ctx, vec![press(Key::F, ctrl)], |_| {}),
      vec![Cmd::FocusFilter]
    );
    assert_eq!(
      frame(&ctx, vec![press(Key::F, Modifiers::SHIFT)], |_| {}),
      vec![Cmd::Like]
    );
    assert_eq!(
      frame(&ctx, vec![press(Key::K, ctrl)], |_| {}),
      vec![Cmd::FocusSearch]
    );
    assert!(frame(&ctx, vec![press(Key::N, ctrl)], |_| {}).is_empty());
  }

  #[test]
  fn ctrl_p_opens_the_party_and_a_plain_p_still_goes_to_the_previous_track() {
    let ctx = Context::default();
    assert_eq!(
      frame(&ctx, vec![press(Key::P, Modifiers::COMMAND)], |_| {}),
      vec![Cmd::Party]
    );
    assert_eq!(
      frame(&ctx, vec![press(Key::P, Modifiers::NONE)], |_| {}),
      vec![Cmd::Previous]
    );
    assert_eq!(Cmd::LeaveParty.action(), Some(Action::LeaveParty));
  }

  #[test]
  fn the_letter_keys_take_either_case_as_the_mocks_handler_does() {
    let ctx = Context::default();
    let both = [
      (Key::N, Cmd::Next),
      (Key::P, Cmd::Previous),
      (Key::Q, Cmd::ShowQueue),
      (Key::H, Cmd::ShowHistory),
      (Key::D, Cmd::Devices),
      (Key::B, Cmd::Lyrics),
    ];
    for (key, cmd) in both {
      for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
        assert_eq!(
          frame(&ctx, vec![press(key, modifiers)], |_| {}),
          vec![cmd],
          "{key:?} {modifiers:?}"
        );
      }
      // With Ctrl held a letter is another key: Ctrl+P is the party, the rest are nothing.
      let with_ctrl = frame(&ctx, vec![press(key, Modifiers::COMMAND)], |_| {});
      assert_eq!(
        with_ctrl,
        if key == Key::P {
          vec![Cmd::Party]
        } else {
          vec![]
        }
      );
    }
  }

  #[test]
  fn plain_f_is_the_follow_or_like_key_and_a_capital_f_always_likes() {
    let ctx = Context::default();
    assert_eq!(
      frame(&ctx, vec![press(Key::F, Modifiers::NONE)], |_| {}),
      vec![Cmd::LikeOrFollow]
    );
    assert_eq!(
      frame(&ctx, vec![press(Key::F, Modifiers::SHIFT)], |_| {}),
      vec![Cmd::Like]
    );
  }

  #[test]
  fn plain_v_opens_the_visualizer_and_a_capital_v_switches_its_style() {
    let ctx = Context::default();
    assert_eq!(
      frame(&ctx, vec![press(Key::V, Modifiers::NONE)], |_| {}),
      vec![Cmd::Visualizer]
    );
    assert_eq!(
      frame(&ctx, vec![press(Key::V, Modifiers::SHIFT)], |_| {}),
      vec![Cmd::VizStyle]
    );
  }

  #[test]
  fn the_seek_keys_follow_the_typed_character_on_any_layout() {
    let ctx = Context::default();
    // A US board: Shift+, types `<`; the key event alone must not seek a second time.
    let us = vec![press(Key::Comma, Modifiers::SHIFT), Event::Text("<".into())];
    assert_eq!(frame(&ctx, us, |_| {}), vec![Cmd::SeekBack]);
    // An ISO board: the `<` key is not one egui knows, only its text arrives.
    let iso = vec![
      press(Key::IntlBackslash, Modifiers::NONE),
      Event::Text(">".into()),
    ];
    assert_eq!(frame(&ctx, iso, |_| {}), vec![Cmd::SeekForward]);
    // The plain `,` and `.` seek too, as in the mock.
    assert_eq!(
      frame(&ctx, vec![press(Key::Period, Modifiers::NONE)], |_| {}),
      vec![Cmd::SeekForward]
    );
    // Typing in a field takes the characters as text.
    let mut text = String::new();
    let mut id = None;
    frame(&ctx, vec![], |ui| {
      id = Some(ui.text_edit_singleline(&mut text).id)
    });
    ctx.memory_mut(|memory| memory.request_focus(id.unwrap()));
    frame(&ctx, vec![], |ui| {
      ui.text_edit_singleline(&mut text);
    });
    let typed = frame(&ctx, vec![Event::Text("<".into())], |ui| {
      ui.text_edit_singleline(&mut text);
    });
    assert!(typed.is_empty());
  }

  #[test]
  fn every_entry_says_what_it_does_and_how_it_is_written() {
    for entry in ENTRIES {
      assert!(!entry.what.trim().is_empty());
      assert!(!entry.chips.is_empty(), "{}", entry.what);
    }
  }

  #[test]
  fn no_key_is_bound_twice() {
    let mut seen: Vec<(Key, bool, bool, bool)> = Vec::new();
    for bind in ENTRIES.iter().flat_map(|entry| entry.binds) {
      let id = (bind.key, bind.mods.command, bind.mods.alt, bind.mods.shift);
      assert!(!seen.contains(&id), "{:?} is bound twice", bind.key);
      seen.push(id);
    }
  }

  #[test]
  fn the_commands_that_are_engine_actions_name_the_matching_action() {
    assert_eq!(Cmd::Next.action(), Some(Action::NextTrack));
    assert_eq!(Cmd::Previous.action(), Some(Action::PreviousTrack));
    assert_eq!(Cmd::SeekForward.action(), Some(Action::SeekForward));
    assert_eq!(Cmd::SeekBack.action(), Some(Action::SeekBackward));
    assert_eq!(Cmd::VolumeUp.action(), Some(Action::VolumeUp));
    assert_eq!(Cmd::VolumeDown.action(), Some(Action::VolumeDown));
    assert_eq!(Cmd::Like.action(), Some(Action::ToggleSaveCurrentItem));
    assert_eq!(Cmd::Shuffle.action(), Some(Action::ToggleShuffle));
    assert_eq!(Cmd::Repeat.action(), Some(Action::CycleRepeat));
    assert_eq!(Cmd::Cheat.action(), None);
    assert_eq!(Cmd::Colour(Colouring::Off).action(), None);
  }
}
