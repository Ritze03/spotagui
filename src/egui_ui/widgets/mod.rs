//! The widgets the regions share: icon buttons, sliders, covers and the track row, all painted
//! from the mock's own icon paths and colours (passed in as a `Palette`).

mod button;
pub mod clip;
mod cover;
pub mod dnd;
pub mod icons;
mod kbd;
pub mod pending;
pub mod prefs;
pub mod reorder;
mod row;
pub mod select;
mod slider;
mod svg;

pub use button::{IconButton, Tone};
pub use cover::{
  cover, cover_swapping, image_menu, image_open, menu_took_click, note_menu_click, open_image,
  paint as paint_cover, paint_reveal, viewer as image_viewer, PATIENCE,
};
pub use icons::Icon;
pub use kbd::{kbd, size as kbd_size};
pub use row::{
  middle_click_command, track_row, track_row_with, RowOut, Trailing, HEIGHT as ROW_HEIGHT,
};
pub use slider::{Slide, Slider, TRACK_HEIGHT};
