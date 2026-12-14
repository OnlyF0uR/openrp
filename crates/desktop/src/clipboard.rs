//! The system clipboard: text copied out of the app and pasted into it.
//!
//! `arboard` does it on Windows, macOS and X11, opened on first use. A
//! Wayland window talks to its compositor over the window's own connection
//! instead (`smithay-clipboard`): `arboard` reaches a Wayland session only
//! through its X11 server, whose clipboard Plasma and the wlroots
//! compositors share with focused X11 windows alone, so what this app
//! copied there never arrived.
//!
//! A copy that fails is not silent: [`Clipboard::take_problem`] hands the
//! app what to tell the user. A test's clipboard ([`Clipboard::default`])
//! never touches the system: it holds the text in memory.

use winit::event_loop::OwnedDisplayHandle;

/// How the clipboard is reached.
enum Backend {
    /// Not opened yet: `arboard` connects on first use.
    Closed,
    /// Windows, macOS, X11.
    System(arboard::Clipboard),
    /// The compositor, over the window's connection.
    #[cfg(target_os = "linux")]
    Wayland(smithay_clipboard::Clipboard),
    /// It could not be opened, which the user was told once.
    Missing,
    /// Held in memory, in tests.
    #[cfg(test)]
    Memory(Option<String>),
}

/// The system clipboard, for text.
pub struct Clipboard {
    // Before `display`: a Wayland backend must go before its connection does.
    backend: Backend,
    /// Keeps the Wayland connection alive for as long as the backend uses it.
    _display: Option<OwnedDisplayHandle>,
    /// What went wrong last, until the app shows it.
    problem: Option<String>,
}

impl Default for Clipboard {
    /// A clipboard that opens the system's on first use; in tests, one
    /// of its own that holds the text in memory.
    fn default() -> Self {
        #[cfg(test)]
        let backend = Backend::Memory(None);
        #[cfg(not(test))]
        let backend = Backend::Closed;
        Self { backend, _display: None, problem: None }
    }
}

impl Clipboard {
    /// The clipboard of the session `display` is connected to.
    ///
    /// On Wayland it connects now, not on first use: it learns that the
    /// window has the keyboard from the events that follow, and the
    /// compositor takes a copy only from the window that has it.
    #[must_use]
    pub fn new(display: OwnedDisplayHandle) -> Self {
        #[cfg(target_os = "linux")]
        {
            use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
            if let Ok(RawDisplayHandle::Wayland(handle)) = display.display_handle().map(|h| h.as_raw()) {
                // SAFETY: the pointer is the `wl_display` of the connection `display`
                // owns, and `display` is kept in the same struct, dropped after
                // the backend, so it stays valid for as long as the backend lives.
                let wayland = unsafe { smithay_clipboard::Clipboard::new(handle.display.as_ptr()) };
                return Self { backend: Backend::Wayland(wayland), _display: Some(display), problem: None };
            }
        }
        Self { backend: Backend::Closed, _display: Some(display), problem: None }
    }

    /// Connects `arboard` if nothing is open yet.
    fn open(&mut self) {
        if matches!(self.backend, Backend::Closed) {
            self.backend = match arboard::Clipboard::new() {
                Ok(system) => Backend::System(system),
                Err(e) => {
                    self.problem = Some(format!("The clipboard cannot be reached: {e}"));
                    Backend::Missing
                }
            };
        }
    }

    /// Puts `text` on the clipboard. Nothing is copied when it is empty:
    /// a copy with nothing selected keeps what was there.
    pub fn copy(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.open();
        match &mut self.backend {
            Backend::System(system) => {
                if let Err(e) = system.set_text(text) {
                    self.problem = Some(format!("That could not be copied: {e}"));
                }
            }
            #[cfg(target_os = "linux")]
            Backend::Wayland(wayland) => wayland.store(text),
            #[cfg(test)]
            Backend::Memory(held) => *held = Some(text.to_owned()),
            Backend::Closed | Backend::Missing => {}
        }
    }

    /// The text on the clipboard, if it holds any.
    pub fn paste(&mut self) -> Option<String> {
        self.open();
        match &mut self.backend {
            Backend::System(system) => match system.get_text() {
                Ok(text) => Some(text),
                // An image, a file, or nothing at all.
                Err(arboard::Error::ContentNotAvailable) => None,
                Err(e) => {
                    self.problem = Some(format!("That could not be pasted: {e}"));
                    None
                }
            },
            // An error here is an empty clipboard, or one without text.
            #[cfg(target_os = "linux")]
            Backend::Wayland(wayland) => wayland.load().ok(),
            #[cfg(test)]
            Backend::Memory(held) => held.clone(),
            Backend::Closed | Backend::Missing => None,
        }
    }

    /// What went wrong since this was last asked, to show the user.
    pub fn take_problem(&mut self) -> Option<String> {
        self.problem.take()
    }
}

#[cfg(test)]
mod tests {
    use super::Clipboard;

    #[test]
    fn copying_nothing_keeps_what_was_copied() {
        let mut clipboard = Clipboard::default();
        assert_eq!(clipboard.paste(), None);
        clipboard.copy("a line");
        clipboard.copy("");
        assert_eq!(clipboard.paste().as_deref(), Some("a line"));
        assert_eq!(clipboard.take_problem(), None);
    }
}
