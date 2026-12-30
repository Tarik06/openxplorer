// SPDX-License-Identifier: AGPL-3.0-only
//! The terminal pane above the status bar, a shell that follows the folder shown.
//!
//! Windows 11 File Explorer has none, so Settings can leave it out (`terminalPaneButton`). The
//! shell is told to change directory only while it waits at its prompt, never while it runs a
//! program, and the pane takes the keyboard from the window's shortcuts while it has the focus.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::location::is_archive_location;
use vte4::prelude::*;

use crate::integration;
use crate::locations::Page;

use super::terminator_profile::TerminatorProfile;
use super::BrowserWindow;

const HEIGHT: i32 = 240;

/// The shells that understand the `cd` the pane types; any other is replaced by bash.
const KNOWN_SHELLS: [&str; 6] = ["bash", "zsh", "fish", "sh", "dash", "ksh"];

/// The window's terminal pane.
#[derive(Debug, Default)]
pub(super) struct TerminalPaneState {
    view: Option<(gtk::ScrolledWindow, vte4::Terminal)>,
    keys: Option<gtk::EventControllerKey>,
    /// The shell's program and, once it started, its process.
    shell: String,
    process: Option<i32>,
    /// The folder the shell was last sent to.
    followed: Option<String>,
    opening: bool,
}

impl BrowserWindow {
    /// Shows or hides the pane; a hidden pane keeps its shell.
    pub(super) fn toggle_terminal_pane(&self) {
        let view = self.imp().terminal_pane.borrow().view.clone();
        match view {
            Some((pane, terminal)) => {
                let shows = !pane.is_visible();
                pane.set_visible(shows);
                if shows {
                    // Read again, so changes made in Terminator show up.
                    if let Some(profile) = TerminatorProfile::load() {
                        profile.apply(&terminal);
                    }
                    terminal.grab_focus();
                }
                self.follow_terminal_pane();
            }
            None => self.open_terminal_pane(),
        }
    }

    /// Updates the status bar's button, and sends the shell to the folder shown.
    pub(super) fn follow_terminal_pane(&self) {
        let enabled = self.context().settings_data().preferences.terminal_pane_button;
        if !enabled && self.imp().terminal_pane.borrow().view.is_some() {
            self.close_terminal_pane();
        }
        let folder = self
            .current_uri()
            .filter(|uri| Page::from_uri(uri).is_none() && !is_archive_location(uri));
        let open = self
            .imp()
            .terminal_pane
            .borrow()
            .view
            .as_ref()
            .is_some_and(|(pane, _)| pane.is_visible());
        self.status_bar()
            .show_terminal_toggle(enabled && (folder.is_some() || open), open);
        let Some(uri) = folder.filter(|_| open) else {
            return;
        };
        if self.imp().terminal_pane.borrow().followed.as_ref() == Some(&uri) {
            return;
        }
        let settings = self
            .context()
            .desktop_integration()
            .settings_directory()
            .to_path_buf();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let directory = integration::terminal_directory(uri.clone(), &settings).await;
                // A folder without a local path leaves the shell where it is.
                if let Ok(directory) = directory {
                    if window.current_uri().as_ref() == Some(&uri) {
                        window.send_terminal_to(uri, &directory.to_string_lossy());
                    }
                }
            }
        ));
    }

    fn send_terminal_to(&self, uri: String, directory: &str) {
        let mut state = self.imp().terminal_pane.borrow_mut();
        let Some(command) = change_directory_command(directory, &state.shell) else {
            return;
        };
        let is_idle = state.process.is_some_and(shell_is_idle);
        let Some(terminal) = state.view.as_ref().map(|(_, terminal)| terminal.clone()) else {
            return;
        };
        if !is_idle {
            return;
        }
        state.followed = Some(uri);
        drop(state);
        terminal.feed_child(&command);
    }

    /// Starts a shell in the folder shown.
    fn open_terminal_pane(&self) {
        let Some(uri) = self.current_uri() else {
            return;
        };
        if std::mem::replace(&mut self.imp().terminal_pane.borrow_mut().opening, true) {
            return;
        }
        let settings = self
            .context()
            .desktop_integration()
            .settings_directory()
            .to_path_buf();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let directory = integration::terminal_directory(uri.clone(), &settings).await;
                window.imp().terminal_pane.borrow_mut().opening = false;
                match directory {
                    Ok(directory) => window.build_terminal_pane(uri, &directory.to_string_lossy()),
                    Err(error) => window.show_message(&error.to_string()),
                }
            }
        ));
    }

    fn build_terminal_pane(&self, uri: String, directory: &str) {
        let Some(column) = self.status_bar().parent().and_downcast::<gtk::Box>() else {
            return;
        };
        let terminal = vte4::Terminal::new();
        terminal.set_scrollback_lines(10_000);
        if let Some(profile) = TerminatorProfile::load() {
            profile.apply(&terminal);
            if profile.copies_on_selection() {
                terminal.connect_selection_changed(|terminal| {
                    if terminal.has_selection() {
                        terminal.copy_clipboard_format(vte4::Format::Text);
                    }
                });
            }
        }
        let label = ox_core::i18n::gettext("Terminal");
        terminal.update_property(&[gtk::accessible::Property::Label(&label)]);
        let pane = gtk::ScrolledWindow::builder()
            .child(&terminal)
            .height_request(HEIGHT)
            .css_classes(["terminal-pane"])
            .build();
        column.insert_child_after(&pane, self.status_bar().prev_sibling().as_ref());
        terminal.connect_child_exited(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, _| window.close_terminal_pane()
        ));
        let keys = self.terminal_pane_keys();
        self.add_controller(keys.clone());
        let shell = user_shell(std::env::var("SHELL").ok());
        {
            let mut state = self.imp().terminal_pane.borrow_mut();
            state.view = Some((pane, terminal.clone()));
            state.keys = Some(keys);
            state.shell.clone_from(&shell);
            state.followed = Some(uri);
        }
        terminal.spawn_async(
            vte4::PtyFlags::DEFAULT,
            Some(directory),
            &[shell.as_str()],
            &[],
            glib::SpawnFlags::DEFAULT,
            || {},
            -1,
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |spawned: Result<glib::Pid, glib::Error>| match spawned {
                    Ok(process) => window.imp().terminal_pane.borrow_mut().process = Some(process.0),
                    Err(error) => {
                        window.close_terminal_pane();
                        window.show_message(&error.to_string());
                    }
                }
            ),
        );
        terminal.grab_focus();
        self.follow_terminal_pane();
    }

    /// Removes the pane; its shell ends with its pseudo-terminal.
    fn close_terminal_pane(&self) {
        let (view, keys) = {
            let mut state = self.imp().terminal_pane.borrow_mut();
            state.process = None;
            state.followed = None;
            (state.view.take(), state.keys.take())
        };
        if let Some(keys) = keys {
            self.remove_controller(&keys);
        }
        if let Some((pane, _)) = view {
            if let Some(column) = pane.parent().and_downcast::<gtk::Box>() {
                column.remove(&pane);
            }
            self.follow_terminal_pane();
        }
    }

    /// Hands every key to the focused terminal before the window's shortcuts. Added when the
    /// pane is built, so it runs before the window's own capture controllers.
    fn terminal_pane_keys(&self) -> gtk::EventControllerKey {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |keys, key, _, modifiers| window.type_into_terminal_pane(keys, key, modifiers)
        ));
        keys
    }

    fn type_into_terminal_pane(
        &self,
        keys: &gtk::EventControllerKey,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let terminal = self
            .imp()
            .terminal_pane
            .borrow()
            .view
            .as_ref()
            .map(|(_, terminal)| terminal.clone());
        // F6 stays the window's, as the way out by keyboard.
        let Some(terminal) = terminal.filter(|terminal| terminal.has_focus() && key != gdk::Key::F6) else {
            return glib::Propagation::Proceed;
        };
        let clipboard = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
        match key {
            gdk::Key::C | gdk::Key::c if modifiers.contains(clipboard) => {
                terminal.copy_clipboard_format(vte4::Format::Text);
            }
            gdk::Key::V | gdk::Key::v if modifiers.contains(clipboard) => terminal.paste_clipboard(),
            _ => {
                keys.forward(&terminal);
            }
        }
        glib::Propagation::Stop
    }
}

/// The user's shell when the pane knows it, else bash.
fn user_shell(shell: Option<String>) -> String {
    shell
        .filter(|path| {
            let name = path.rsplit('/').next().unwrap_or_default();
            path.starts_with('/') && KNOWN_SHELLS.contains(&name)
        })
        .unwrap_or_else(|| "/bin/bash".to_owned())
}

/// The line that sends `shell` to `directory`, or `None` for a name with control characters,
/// which the shell's line editor would run as keys.
fn change_directory_command(directory: &str, shell: &str) -> Option<Vec<u8>> {
    if directory.chars().any(char::is_control) {
        return None;
    }
    let quoted = if shell.ends_with("/fish") {
        directory.replace('\\', r"\\").replace('\'', r"\'")
    } else {
        directory.replace('\'', r"'\''")
    };
    // Ctrl+E Ctrl+U drop a half-typed line; the leading space keeps the command out of history.
    Some(format!("\x05\x15 cd -- '{quoted}'\r").into_bytes())
}

/// Whether the shell `process` waits itself, with no program of its own in the foreground.
fn shell_is_idle(process: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{process}/stat")).is_ok_and(|stat| is_in_foreground(&stat))
}

/// Whether a `/proc/<pid>/stat` line's process group is its terminal's foreground group.
fn is_in_foreground(stat: &str) -> bool {
    // After the name: state, ppid, pgrp, session, tty_nr, tpgid.
    let Some((_, fields)) = stat.rsplit_once(')') else {
        return false;
    };
    let mut fields = fields.split_whitespace().skip(2);
    let group = fields.next();
    group.is_some() && group == fields.nth(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_name_is_quoted_and_one_with_control_characters_is_refused() {
        assert_eq!(
            change_directory_command("/home/demo/it's $(here)", "/bin/bash"),
            Some(b"\x05\x15 cd -- '/home/demo/it'\\''s $(here)'\r".to_vec())
        );
        assert_eq!(
            change_directory_command(r"/home/demo/a\'b", "/usr/bin/fish"),
            Some(b"\x05\x15 cd -- '/home/demo/a\\\\\\'b'\r".to_vec())
        );
        assert_eq!(change_directory_command("/home/demo/a\nb", "/bin/bash"), None);
        assert_eq!(change_directory_command("/home/demo/a\u{3}b", "/bin/bash"), None);
    }

    #[test]
    fn only_a_shell_waiting_at_its_prompt_is_idle() {
        assert!(is_in_foreground("42 (bash) S 1 42 42 34816 42 0"));
        assert!(!is_in_foreground("42 (bash) S 1 42 42 34816 77 0"));
        assert!(!is_in_foreground("nonsense"));
    }

    #[test]
    fn an_unknown_shell_is_replaced_by_bash() {
        assert_eq!(user_shell(Some("/usr/bin/zsh".to_owned())), "/usr/bin/zsh");
        assert_eq!(user_shell(Some("/usr/bin/nu".to_owned())), "/bin/bash");
        assert_eq!(user_shell(None), "/bin/bash");
    }
}
