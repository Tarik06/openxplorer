// SPDX-License-Identifier: AGPL-3.0-only
//! The terminal pane's looks, taken from Terminator's default profile.
//!
//! Terminator writes only the settings changed from its defaults, so a missing one takes
//! Terminator's default. Without a Terminator configuration the pane keeps VTE's own looks.

use std::collections::HashMap;
use std::io::Read;

use gtk::{gdk, glib, pango};
use vte4::prelude::*;

/// The most bytes read of the configuration.
const SIZE_LIMIT: u64 = 64 * 1024;

const DEFAULT_PALETTE: &str = "#2e3436:#cc0000:#4e9a06:#c4a000:#3465a4:#75507b:#06989a:#d3d7cf:\
                               #555753:#ef2929:#8ae234:#fce94f:#729fcf:#ad7fa8:#34e2e2:#eeeeec";

/// The settings of Terminator's `[[default]]` profile.
#[derive(Debug, Default)]
pub(super) struct TerminatorProfile(HashMap<String, String>);

impl TerminatorProfile {
    /// The user's profile, or `None` without a configuration file.
    pub(super) fn load() -> Option<Self> {
        let path = glib::user_config_dir().join("terminator/config");
        let mut text = String::new();
        let file = std::fs::File::open(path).ok()?;
        file.take(SIZE_LIMIT).read_to_string(&mut text).ok()?;
        Some(Self::parse(&text))
    }

    fn parse(text: &str) -> Self {
        let mut values = HashMap::new();
        let (mut section, mut profile) = ("", "");
        for line in text.lines().map(str::trim) {
            if line.starts_with("[[") {
                profile = line.trim_matches(['[', ']']);
            } else if line.starts_with('[') {
                section = line.trim_matches(['[', ']']);
                profile = "";
            } else if section == "profiles" && profile == "default" {
                if let Some((key, value)) = line.split_once('=') {
                    let value = value.trim().trim_matches(['"', '\'']);
                    values.insert(key.trim().to_owned(), value.to_owned());
                }
            }
        }
        Self(values)
    }

    fn text<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.0.get(key).map_or(default, String::as_str)
    }

    fn flag(&self, key: &str, default: bool) -> bool {
        self.0
            .get(key)
            .map_or(default, |value| value.eq_ignore_ascii_case("true"))
    }

    fn color(&self, key: &str, default: &str) -> Option<gdk::RGBA> {
        gdk::RGBA::parse(self.text(key, default)).ok()
    }

    /// The 16 colours of the palette, or `None` when it does not list 16.
    fn palette(&self) -> Option<Vec<gdk::RGBA>> {
        let colors: Vec<gdk::RGBA> = self
            .text("palette", DEFAULT_PALETTE)
            .split(':')
            .filter_map(|color| gdk::RGBA::parse(color.trim()).ok())
            .collect();
        (colors.len() == 16).then_some(colors)
    }

    /// The scrollback in lines, -1 for no limit.
    fn scrollback_lines(&self) -> i32 {
        if self.flag("scrollback_infinite", false) {
            return -1;
        }
        self.text("scrollback_lines", "500").parse().unwrap_or(500)
    }

    /// Whether selecting text copies it.
    pub(super) fn copies_on_selection(&self) -> bool {
        self.flag("copy_on_selection", false)
    }

    /// Gives `terminal` the profile's colours, font, cursor and scrolling.
    pub(super) fn apply(&self, terminal: &vte4::Terminal) {
        if !self.flag("use_theme_colors", false) {
            let foreground = self.color("foreground_color", "#aaaaaa");
            let background = self.color("background_color", "#000000");
            if let Some(palette) = self.palette() {
                let palette: Vec<&gdk::RGBA> = palette.iter().collect();
                terminal.set_colors(foreground.as_ref(), background.as_ref(), &palette);
            }
        }
        if !self.flag("use_system_font", true) {
            let font = pango::FontDescription::from_string(self.text("font", "Mono 10"));
            terminal.set_font(Some(&font));
        }
        terminal.set_cursor_shape(match self.text("cursor_shape", "block") {
            "ibeam" => vte4::CursorShape::Ibeam,
            "underline" => vte4::CursorShape::Underline,
            _ => vte4::CursorShape::Block,
        });
        terminal.set_cursor_blink_mode(if self.flag("cursor_blink", true) {
            vte4::CursorBlinkMode::On
        } else {
            vte4::CursorBlinkMode::Off
        });
        // Terminator 1.x calls the cursor's colour `cursor_color`.
        let cursor = self.0.get("cursor_bg_color").or(self.0.get("cursor_color"));
        terminal.set_color_cursor(cursor.and_then(|color| gdk::RGBA::parse(color.as_str()).ok()).as_ref());
        let cursor_text = self.0.get("cursor_fg_color");
        terminal.set_color_cursor_foreground(
            cursor_text
                .and_then(|color| gdk::RGBA::parse(color.as_str()).ok())
                .as_ref(),
        );
        terminal.set_scrollback_lines(self.scrollback_lines().into());
        terminal.set_scroll_on_output(self.flag("scroll_on_output", false));
        terminal.set_scroll_on_keystroke(self.flag("scroll_on_keystroke", true));
        terminal.set_audible_bell(self.flag("audible_bell", false));
        terminal.set_bold_is_bright(self.flag("bold_is_bright", false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_default_profile_is_read() {
        let profile = TerminatorProfile::parse(
            "[global_config]\n  cursor_shape = underline\n[profiles]\n  [[default]]\n    \
             background_color = \"#300a24\"\n    scrollback_infinite = True\n  [[other]]\n    \
             background_color = \"#ffffff\"\n[layouts]\n  [[default]]\n    font = Serif 20\n",
        );

        assert_eq!(profile.text("background_color", ""), "#300a24");
        assert_eq!(profile.text("cursor_shape", "block"), "block");
        assert_eq!(profile.text("font", "Mono 10"), "Mono 10");
        assert_eq!(profile.scrollback_lines(), -1);
        assert_eq!(profile.palette().map(|colors| colors.len()), Some(16));
    }
}
