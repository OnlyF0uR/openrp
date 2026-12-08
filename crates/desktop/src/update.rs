//! Updating the app (Settings › About): the version that runs, and a
//! button that looks for a newer one.
//!
//! Every step is the user's click: looking, downloading, restarting. The
//! app never looks for a release by itself, and a version that was
//! downloaded waits until the user restarts into it. What a release must
//! be to be taken is `openrp_core::update`'s.

use openrp_core::update::{DOWNLOADS, Job, Release, Report, Staged};

use crate::app::Action;
use crate::paint::{Painter, Rect};
use crate::theme;
use crate::ui::{ButtonStyle, Ui, button, icon, row};

/// Every release, with what it changed.
const RELEASES: &str = "https://github.com/OnlyF0uR/openrp/releases";
/// Height of a row.
const ROW_H: f32 = 58.0;

/// How far updating has come since the app started.
#[derive(Debug, Default)]
pub enum Updater {
    /// Nobody asked yet.
    #[default]
    Idle,
    /// Looking for a newer version.
    Checking,
    /// Looked: this is the newest.
    Newest,
    /// A newer version is out.
    Available(Release),
    /// It is being downloaded.
    Downloading {
        /// The version.
        release: Release,
        /// Bytes so far.
        done: u64,
        /// Bytes in all.
        size: u64,
    },
    /// It is downloaded and checked: a restart away.
    Ready(Staged),
    /// It is in place, and the app is closing to start it.
    Restarting,
    /// Something went wrong; why.
    Failed(String),
}

impl Updater {
    /// Takes in what a job came to, or how far a download is.
    pub fn report(&mut self, report: Report) {
        *self = match (std::mem::take(self), report) {
            (_, Report::Checked(Ok(Some(release)))) => Self::Available(release),
            (_, Report::Checked(Ok(None))) => Self::Newest,
            (Self::Downloading { release, .. }, Report::Progress { done, size }) => {
                Self::Downloading { release, done, size }
            }
            (_, Report::Downloaded(Ok(staged))) => Self::Ready(staged),
            (_, Report::Checked(Err(why)) | Report::Downloaded(Err(why))) => Self::Failed(why),
            // Progress of a download nobody waits for any more.
            (state, Report::Progress { .. }) => state,
        };
    }

    /// The line under the row's title.
    fn detail(&self) -> String {
        match self {
            Self::Idle => "Looks for a newer version when you ask, never by itself.".into(),
            Self::Checking => "Looking for a newer version…".into(),
            Self::Newest => "You have the newest version.".into(),
            Self::Available(release) => format!("Version {} is out.", release.version),
            Self::Downloading { release, done, size } => {
                format!("Downloading version {}: {}%", release.version, done * 100 / (*size).max(1))
            }
            Self::Ready(staged) => format!("Version {} is ready: restart to use it.", staged.version),
            Self::Restarting => "Restarting…".into(),
            Self::Failed(_) => "The update did not work.".into(),
        }
    }
}

/// Draws the About page from `y`: the app, the update row, and the
/// release notes. `busy` says a reply is being written, which a restart
/// would cut off. Returns where the page ends.
pub fn draw(
    p: &mut Painter,
    ui: &mut Ui,
    (x, top, width): (f32, f32, f32),
    updater: &mut Updater,
    busy: bool,
    actions: &mut Vec<Action>,
) -> f32 {
    let t = p.theme;
    // The app itself: its mark, name and version.
    let card = Rect::new(x, top, width, 96.0);
    p.bordered(card, t.surface, theme::RADIUS, 1.0, t.border);
    crate::ui::logo(p, Rect::new(card.x + 20.0, card.y + 20.0, 56.0, 56.0));
    p.label("OpenRP", theme::TITLE, card.x + 96.0, card.y + 24.0, t.text);
    let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
    p.label(version, theme::SMALL, card.x + 96.0, card.y + 54.0, t.text_muted);
    let mut y = card.bottom() + 34.0;

    y = heading(p, x, y, "Updates");
    let line = Rect::new(x, y, width, ROW_H);
    let at = |width: f32| Rect::new(line.right() - 12.0 - width, line.y + 13.0, width, 32.0);
    let room = match updater {
        Updater::Failed(_) => 262.0,
        Updater::Restarting => 0.0,
        _ => 184.0,
    };
    let glyph = if matches!(updater, Updater::Newest) { icon::BADGE_CHECK } else { icon::DOWNLOAD };
    row(p, line, glyph, "OpenRP updates", &updater.detail(), room);
    let mut next = None;
    match &*updater {
        Updater::Idle | Updater::Newest | Updater::Checking => {
            let idle = !matches!(updater, Updater::Checking);
            if button(p, ui, at(160.0), "Check for updates", ButtonStyle::Secondary, idle) {
                actions.push(Action::Update(Job::Check));
                next = Some(Updater::Checking);
            }
        }
        Updater::Available(release) => {
            if button(p, ui, at(100.0), "Update", ButtonStyle::Primary, true) {
                actions.push(Action::Update(Job::Download(release.clone())));
                next = Some(Updater::Downloading { release: release.clone(), done: 0, size: 1 });
            }
        }
        Updater::Downloading { done, size, .. } => {
            let track = Rect::new(line.right() - 172.0, line.y + 26.0, 160.0, 6.0);
            p.rect(track, t.hover, 3.0);
            let part = (*done as f32 / (*size).max(1) as f32).clamp(0.0, 1.0);
            p.rect(Rect::new(track.x, track.y, (track.w * part).max(6.0), track.h), t.accent, 3.0);
        }
        Updater::Ready(staged) => {
            if button(p, ui, at(160.0), "Restart to update", ButtonStyle::Primary, true) {
                actions.push(Action::InstallUpdate(staged.clone()));
                next = Some(Updater::Restarting);
            }
        }
        Updater::Restarting => {}
        Updater::Failed(_) => {
            if button(p, ui, at(100.0), "Try again", ButtonStyle::Secondary, true) {
                actions.push(Action::Update(Job::Check));
                next = Some(Updater::Checking);
            }
            let page = Rect::new(line.right() - 12.0 - 100.0 - 8.0 - 132.0, line.y + 13.0, 132.0, 32.0);
            if button(p, ui, page, "Download page", ButtonStyle::Ghost, true) {
                actions.push(Action::OpenLink(DOWNLOADS.into()));
            }
        }
    }
    y = line.bottom();
    // Under the row, in full: why it failed, or what a restart costs.
    let under = match &*updater {
        Updater::Failed(why) => Some(why.as_str()),
        Updater::Ready(_) if busy => Some("A reply is being written: restarting stops it."),
        _ => None,
    };
    if let Some(text) = under {
        y = note(p, (x + 2.0, y + 10.0, width - 4.0), text);
    }
    if let Some(next) = next {
        *updater = next;
    }
    y += 12.0;

    let line = Rect::new(x, y, width, ROW_H);
    row(p, line, icon::SCROLL, "What's new", "Every release, and what it changed.", 116.0);
    if button(p, ui, at_row(line, 100.0), "Open", ButtonStyle::Secondary, true) {
        actions.push(Action::OpenLink(RELEASES.into()));
    }
    y = line.bottom() + 14.0;
    note(
        p,
        (x, y, width),
        "Updates are signed, and checked before they are installed. OpenRP replaces itself where it runs, \
         so a copy you unpacked anywhere updates too; your stories in ~/.openrp are never touched.",
    )
}

/// A heading over a group of rows; returns where they start.
fn heading(p: &mut Painter, x: f32, y: f32, title: &str) -> f32 {
    p.label(title, theme::LABEL, x, y, p.theme.text);
    y + 30.0
}

/// A control of `width` right-aligned in `line`.
fn at_row(line: Rect, width: f32) -> Rect {
    Rect::new(line.right() - 12.0 - width, line.y + (line.h - 32.0) * 0.5, width, 32.0)
}

/// Small faint text wrapped to `w`; returns where it ends.
fn note(p: &mut Painter, (x, y, w): (f32, f32, f32), text: &str) -> f32 {
    let layout = p.layout(text, theme::TINY, Some(w));
    p.text(&layout, x, y, p.theme.text_faint);
    y + layout.height()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_move_the_update_along() {
        let mut updater = Updater::Checking;
        updater.report(Report::Checked(Ok(None)));
        assert!(matches!(updater, Updater::Newest));
        assert_eq!(updater.detail(), "You have the newest version.");
        // Progress with no download running changes nothing.
        updater.report(Report::Progress { done: 1, size: 2 });
        assert!(matches!(updater, Updater::Newest));
        updater.report(Report::Checked(Err("offline".into())));
        assert!(matches!(&updater, Updater::Failed(why) if why == "offline"));
        updater.report(Report::Downloaded(Err("no room".into())));
        assert!(matches!(&updater, Updater::Failed(why) if why == "no room"));
    }
}
