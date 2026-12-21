//! The sidebar: the library (worlds, characters, personas), then every
//! saved chat and story, the pinned first, then the rest newest first, each
//! with its partner's portrait or its world's picture; the search, import
//! and home are icons over them, the settings an icon at the foot.

use openrp_core::unix_now;
use winit::window::CursorIcon;

use super::{Chat, Menu, PRIMARY_KEY, Page, ago};
use crate::app::Action;
use crate::library::{Kind, portrait};
use crate::paint::{Painter, Rect, fade, mix};
use crate::theme;
use crate::ui::{Ui, icon, icon_button, id};

/// Height of a library row.
const ROW_H: f32 = 32.0;
/// Height of a story's row.
const STORY_H: f32 = 46.0;
/// Inset of rows from the sidebar's edges.
const INSET: f32 = theme::GAP;
/// Height of the heading between the pinned stories and the rest.
const CAPTION_H: f32 = 30.0;

impl Chat {
    pub(super) fn draw_sidebar(&mut self, p: &mut Painter, ui: &mut Ui, area: Rect, actions: &mut Vec<Action>) {
        let t = p.theme;
        let width = area.w - 2.0 * INSET;

        p.label("LIBRARY", theme::CAPTION, INSET + 10.0, area.y + 9.0, t.text_faint);
        let mut y = area.y + 34.0;
        for kind in Kind::ALL {
            let page = Page::Library(kind);
            let glyph = match kind {
                Kind::World => icon::GLOBE,
                Kind::Character => icon::USERS,
                Kind::Persona => icon::DRAMA,
            };
            let row = Rect::new(INSET, y, width, ROW_H);
            if list_row(p, ui, row, (glyph, kind.plural()), self.page == page) {
                self.show(page);
            }
            y += ROW_H + 2.0;
        }

        // The stories' heading, with import, the search and a new story at
        // its right; their hints take the heading's place while they show.
        let top = y + 12.0;
        let add = Rect::new(area.right() - INSET - 29.0, top, 28.0, 28.0);
        let search = Rect::new(add.x - 30.0, top, 28.0, 28.0);
        let import = Rect::new(search.x - 30.0, top, 28.0, 28.0);
        // Something new (Ctrl/Cmd+N) starts at home: a chat or a story.
        if tool(p, ui, add, icon::PLUS, &format!("New chat or story  {PRIMARY_KEY}+N"), import.x - 8.0) {
            self.go_home();
        }
        // Story files (exported from a story's menu) come back in.
        if tool(p, ui, import, icon::IMPORT, "Import stories", import.x - 8.0) {
            actions.push(Action::ImportStories);
        }
        if tool(p, ui, search, icon::SEARCH, &format!("Search  {PRIMARY_KEY}+K"), import.x - 8.0) {
            self.open_spotlight();
            // The click that opened it is spent: Spotlight would take it
            // for one outside it, and close.
            ui.released = false;
        }
        // The app's own things, as icons at the foot.
        let foot = area.bottom() - INSET - 30.0;
        let settings = Rect::new(INSET, foot, 30.0, 30.0);
        if self.settings_open {
            p.rect(settings, t.active, theme::RADIUS_SM);
        }
        if tool(p, ui, settings, icon::SETTINGS, &format!("Settings  {PRIMARY_KEY}+,"), -(settings.right() + 8.0)) {
            self.toggle_settings();
        }
        let list = Rect::new(0.0, top + 32.0, area.w, foot - 6.0 - top - 32.0);
        let pinned_above = self.draw_stories(p, ui, list, actions);
        // The heading names what is at the list's top: the pinned stories
        // until the rest's own heading scrolls up into its place.
        if ![add, search, import].into_iter().any(|tool| ui.hovered(tool)) {
            let heading = if pinned_above { "PINNED" } else { "RECENT" };
            p.label(heading, theme::CAPTION, INSET + 10.0, top + 7.0, t.text_faint);
        }
    }

    /// Every saved story in `list`, the pinned first, the open one lit.
    /// Returns whether pinned stories are at the list's top.
    fn draw_stories(&mut self, p: &mut Painter, ui: &mut Ui, list: Rect, actions: &mut Vec<Action>) -> bool {
        let t = p.theme;
        let width = list.w - 2.0 * INSET;
        let shown = |c: &&super::Conversation| !c.is_fresh();
        let pinned = self.conversations.iter().filter(shown).filter(|c| c.pinned).count();
        let rest = self.conversations.iter().filter(shown).count() - pinned;
        // The rest get a heading of their own under the pinned.
        let caption = if pinned > 0 && rest > 0 { CAPTION_H } else { 0.0 };
        let content_h = (pinned + rest) as f32 * (STORY_H + 2.0) + caption;
        let offset = self.sidebar_scroll.update(ui, ui.hovered(list));
        self.sidebar_scroll.finish(ui, content_h, list.h);
        if content_h == 0.0 {
            p.label("No chats or stories yet", theme::SMALL, INSET + 10.0, list.y + 6.0, t.text_faint);
        }

        let clip = p.push_clip(list);
        let now = unix_now();
        let on_chat = self.page == Page::Chat;
        let mut open = None;
        let menu_open = match self.menu {
            Some(Menu::Session(id)) => Some(id),
            _ => None,
        };
        let mut toggle_menu = None;
        let mut y = list.y - offset;
        let rest_top = y + pinned as f32 * (STORY_H + 2.0);
        let ordered = self.conversations.iter().filter(shown).filter(|c| c.pinned);
        let mut captioned = caption == 0.0;
        for conversation in ordered.chain(self.conversations.iter().filter(shown).filter(|c| !c.pinned)) {
            if !conversation.pinned && !captioned {
                captioned = true;
                // Faded as it nears the top, where the fixed heading takes over.
                let ink = fade(t.text_faint, ((y - list.y) / 12.0).clamp(0.0, 1.0));
                p.label("RECENT", theme::CAPTION, INSET + 10.0, y + 9.0, ink);
                y += caption;
            }
            let item = Rect::new(INSET, y, width, STORY_H);
            y += STORY_H + 2.0;
            if item.bottom() < list.y || item.y > list.bottom() {
                continue;
            }
            // Rows scrolled under the list edges must not react.
            let hovered = ui.hovered(item) && list.contains(ui.mouse);
            let hover = ui.anim(id(("conversation", conversation.id)), hovered);
            let selected = on_chat && conversation.id == self.current;
            p.rect(item, if selected { t.active } else { fade(t.hover, hover) }, theme::RADIUS);

            let face = Rect::new(item.x + 8.0, item.y + 8.0, 30.0, 30.0);
            let partner = conversation.face();
            let (name, about) = if let Some(partner) = &partner {
                // A chat is named after who it is with; its first words follow.
                let picture = self.library.portrait_path(&partner.portrait);
                portrait(p, picture.as_deref(), (&partner.name, &partner.color), face, 15.0);
                let ink = theme::character_color(&t, &partner.name, &partner.color);
                let ring = Rect::new(face.x - 1.5, face.y - 1.5, face.w + 3.0, face.h + 3.0);
                p.bordered(ring, [0.0; 4], ring.w * 0.5, 1.0, fade(ink, 0.7));
                // Under their name, the chat's latest words.
                let latest = if conversation.load == super::Load::Loaded {
                    openrp_core::preview(conversation.entries.iter().map(|e| &e.message))
                } else {
                    conversation.preview.clone()
                };
                (partner.name.as_str(), if latest.is_empty() { "New chat".to_owned() } else { latest })
            } else {
                // A story nobody named yet is called after its world.
                let world = conversation.world.as_deref().and_then(|w| self.library.get(Kind::World, w));
                let place = world.map(|w| w.name.as_str());
                let (name, about) = match (conversation.title.as_str(), place) {
                    ("", Some(place)) => (place, "New story"),
                    ("", None) => ("New story", ""),
                    (title, place) => (title, place.unwrap_or("")),
                };
                // Its world's picture, as its face.
                let picture = world.and_then(|w| self.library.portrait_path(&w.portrait));
                portrait(p, picture.as_deref(), (place.unwrap_or(name), ""), face, 8.0);
                (name, about.to_owned())
            };

            // Right side: age, or the session's menu (duplicate, delete) while hovered.
            let mut on_control = false;
            let right_w = if hovered || menu_open == Some(conversation.id) {
                let dots = Rect::new(item.right() - 30.0, item.y + 11.0, 24.0, 24.0);
                let over = hovered && dots.contains(ui.mouse);
                if over || menu_open == Some(conversation.id) {
                    p.rect(dots, if selected { t.hover } else { t.active }, theme::RADIUS_SM - 2.0);
                }
                let center = (dots.x + 12.0, dots.y + 12.0);
                icon::draw(p, icon::ELLIPSIS, center, 16.0, if over { t.text } else { t.text_muted });
                on_control = over;
                if over && ui.clicked(dots) {
                    toggle_menu = Some((conversation.id, dots));
                }
                34.0
            } else if conversation.busy() {
                let pulse = 0.5 + 0.5 * (ui.time * 4.0).sin();
                p.rect(Rect::new(item.right() - 17.0, item.y + 12.0, 6.0, 6.0), fade(t.accent, 0.4 + 0.6 * pulse), 3.0);
                24.0
            } else {
                let age = p.layout(&ago(now, conversation.updated), theme::TINY, None);
                p.text(&age, item.right() - 10.0 - age.width(), item.y + 8.0, t.text_faint);
                age.width() + 16.0
            };

            let mut title = p.layout(name, theme::LABEL, None);
            title.truncate(p.fonts, item.w - 48.0 - right_w);
            let bright = if selected { 1.0 } else { 0.4 + 0.6 * hover };
            p.text(&title, item.x + 48.0, item.y + 6.0, mix(t.text_muted, t.text, bright));
            let mut about = p.layout(&about, theme::TINY, None);
            about.truncate(p.fonts, item.w - 58.0);
            p.text(&about, item.x + 48.0, item.y + 25.0, t.text_faint);
            if hovered {
                ui.cursor = CursorIcon::Pointer;
                if !on_control && ui.clicked(item) {
                    open = Some(conversation.id);
                }
            }
        }
        // The list fades out at its edges rather than being cut.
        if content_h > list.h {
            let edge = 16.0;
            if offset > 0.5 {
                p.gradient(Rect::new(0.0, list.y, list.w, edge), t.panel, fade(t.panel, 0.0), 0.0);
            }
            p.gradient(Rect::new(0.0, list.bottom() - edge, list.w, edge), fade(t.panel, 0.0), t.panel, 0.0);
        }
        p.set_clip(clip);

        if let Some(id) = open {
            self.open(id, actions);
        }
        if let Some((id, anchor)) = toggle_menu {
            self.toggle_menu_at(Menu::Session(id), anchor);
        }
        pinned > 0 && (rest == 0 || rest_top + 9.0 > list.y)
    }
}

/// An icon button that says what it does (and its shortcut) beside it
/// while the mouse is over it: `hint` ending at `beside`, or, when that is
/// negative, starting at its absolute value. Returns whether it was clicked.
fn tool(p: &mut Painter, ui: &mut Ui, rect: Rect, glyph: char, hint: &str, beside: f32) -> bool {
    if ui.hovered(rect) {
        let hint = p.layout(hint, theme::TINY, None);
        let x = if beside < 0.0 { -beside } else { beside - hint.width() };
        p.text(&hint, x, rect.y + (rect.h - hint.height()) * 0.5, p.theme.text_faint);
    }
    icon_button(p, ui, rect, glyph, true)
}

/// Draws a library row: an icon and a label. Returns whether it was clicked.
fn list_row(p: &mut Painter, ui: &mut Ui, rect: Rect, (glyph, label): (char, &str), selected: bool) -> bool {
    let t = p.theme;
    let hovered = ui.hovered(rect);
    let hover = ui.anim(id(("library", label)), hovered);
    p.rect(rect, if selected { t.active } else { fade(t.hover, hover) }, theme::RADIUS_SM);
    let color = if selected { t.text } else { mix(t.text_muted, t.text, hover) };
    let mid = rect.y + rect.h * 0.5;
    icon::draw(p, glyph, (rect.x + 20.0, mid), 16.0, color);
    let layout = p.layout(label, theme::SMALL, None);
    p.text(&layout, rect.x + 36.0, mid - layout.height() * 0.5, color);
    if hovered {
        ui.cursor = CursorIcon::Pointer;
    }
    ui.clicked(rect)
}
