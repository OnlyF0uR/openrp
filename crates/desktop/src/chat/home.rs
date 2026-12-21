//! Home: what a new conversation shows before it is anything. First the way
//! back into the latest chat or story, a picture as wide as the page; then
//! two ways into something new, one row under the other: chat one-on-one with a character (their portraits, the
//! favourites and those chatted with lately first; a click opens the latest
//! chat with them or starts one), or play a story in a world with a whole
//! cast (its pictures; a click starts one). Each row ends in its library
//! page, and an empty library offers to create (or import) the first.

use std::collections::HashMap;

use openrp_core::faces;
use winit::window::CursorIcon;

use super::{Chat, Conversation, Load, PRIMARY_KEY, Page};
use crate::app::Action;
use crate::library::{Kind, Record, portrait, shade};
use crate::paint::{Painter, Rect, fade, mix};
use crate::starters::{self, Pick};
use crate::text::{FontId, Style};
use crate::theme;
use crate::ui::{Ui, icon, id, keycap, logo};

/// Widest the home column gets.
const WIDTH: f32 = 860.0;
/// Space between tiles.
const TILE_GAP: f32 = 12.0;
/// Narrowest a character's tile gets; they stand tall.
const PERSON_W: f32 = 118.0;
/// A character tile's height for its width.
const PERSON_ASPECT: f32 = 1.32;
/// Narrowest a world's tile gets; they lie wide.
const WORLD_W: f32 = 200.0;
/// A world tile's height for its width.
const WORLD_ASPECT: f32 = 0.56;
/// Height of the name band at a tile's foot.
const BAND: f32 = 34.0;
/// Height of the picture leading back into the latest conversation.
const HERO_H: f32 = 208.0;

/// What a click on the home screen asks for.
enum Click {
    /// Go on with this conversation.
    Continue(u64),
    /// Chat with this library character.
    Chat(String),
    /// Start a story in this world.
    Play(String),
    /// Show this library page.
    Library(Kind),
    /// Open a new form on this library page.
    Create(Kind),
    /// Read character cards from other apps.
    Import,
    /// Add this starter to the library and begin with it.
    Begin(Pick),
}

/// One tile of a row: a record, or the way to its whole page.
enum Tile<'a> {
    Record(&'a Record, Kind),
    Starter(Pick),
    More(Kind, usize),
}

/// The tiles of a row of `kind` with room for `columns`: the `records` that
/// fit, and when some do not (or there are none) one leading to the rest.
///
/// While all of them are starters (or there are none), the starters not
/// picked yet fill the row.
fn row(records: Vec<&Record>, kind: Kind, columns: usize) -> Vec<Tile<'_>> {
    let total = records.len();
    let has = |id: &str| records.iter().any(|r| r.id == id);
    if records.iter().all(|r| starters::is_starter(&r.id)) {
        let left: Vec<Pick> = match kind {
            Kind::World => starters::PLACES.iter().filter(|w| !has(&w.id())).map(Pick::Place).collect(),
            _ => starters::offered().filter(|c| !has(&c.id())).map(Pick::Person).collect(),
        };
        let mut tiles: Vec<Tile<'_>> = records.into_iter().map(|r| Tile::Record(r, kind)).collect();
        tiles.extend(left.into_iter().map(Tile::Starter));
        tiles.truncate(columns.saturating_sub(1).max(1));
        tiles.push(Tile::More(kind, total));
        return tiles;
    }
    let shown = if total > columns { columns - 1 } else { total };
    let mut tiles: Vec<Tile<'_>> = records.into_iter().take(shown).map(|r| Tile::Record(r, kind)).collect();
    if total > shown || total == 0 {
        tiles.push(Tile::More(kind, total));
    }
    tiles
}

impl Chat {
    /// Draws the home screen in `view`, and does what was clicked.
    pub(super) fn draw_home(&mut self, p: &mut Painter, ui: &mut Ui, view: Rect, actions: &mut Vec<Action>) {
        let t = p.theme;
        let width = (view.w - 64.0).min(WIDTH);
        let x = view.x + ((view.w - width) * 0.5).round();
        let cx = x + width * 0.5;
        let characters = self.chat_candidates();
        let mut worlds: Vec<&Record> = self.library.list(Kind::World).iter().collect();
        worlds.sort_by_key(|w| !w.favorite);

        // One row of each, as many tiles as fit (the last leads to the rest).
        let fit = |min: f32| ((width + TILE_GAP) / (min + TILE_GAP)).floor().max(1.0) as usize;
        let (person_cols, world_cols) = (fit(PERSON_W).min(6), fit(WORLD_W).min(4));
        let people = row(characters, Kind::Character, person_cols);
        let places = row(worlds, Kind::World, world_cols);
        let person_w = ((width - TILE_GAP * (person_cols as f32 - 1.0)) / person_cols as f32).floor();
        let world_w = ((width - TILE_GAP * (world_cols as f32 - 1.0)) / world_cols as f32).floor();
        let person_h = (person_w * PERSON_ASPECT).round();
        let world_h = (world_w * WORLD_ASPECT).round();

        // Centred in the view while it fits; scrolled when it does not.
        let latest = self.conversations.iter().filter(|c| !c.is_fresh()).max_by_key(|c| c.updated);
        let blurb = "Chat one-on-one with a character, or play a story in a world with a whole cast.";
        let head_h = if latest.is_some() { HERO_H + 34.0 } else { 36.0 + 20.0 + 32.5 + 6.0 + 20.0 + 34.0 };
        let content_h = head_h + 2.0 * (34.0 + 30.0) + person_h + world_h + 30.0;
        let mut scroll = self.home_scroll;
        let offset = scroll.update(ui, ui.hovered(view));
        let mut y = view.y + ((view.h - content_h) * 0.45).max(20.0).round() - offset;
        let clip = p.push_clip(view);
        let interactive = view.contains(ui.mouse);
        let mut click = None;
        if let Some(latest) = latest {
            let hero = Rect::new(x, y, width, HERO_H);
            if self.hero(p, ui, hero, latest) && interactive {
                click = Some(Click::Continue(latest.id));
            }
            y += HERO_H + 34.0;
        } else {
            logo(p, Rect::new(cx - 18.0, y, 36.0, 36.0));
            y += 36.0 + 20.0;
            let title = p.layout("Who's it going to be?", theme::DISPLAY, None);
            p.text_centered(&title, cx - title.width() * 0.5, y, title.width(), t.text);
            y += title.height() + 6.0;
            let blurb = p.layout(blurb, theme::SMALL, Some(width));
            p.text_centered(&blurb, cx - blurb.width() * 0.5, y, blurb.width(), t.text_muted);
            y += blurb.height() + 34.0;
        }

        y = heading(p, (icon::MESSAGE, "Chat with someone"), "Just the two of you, in their own voice", (x, y, width));
        for (k, tile) in people.iter().enumerate() {
            let rect = Rect::new(x + k as f32 * (person_w + TILE_GAP), y, person_w, person_h);
            click = click.or(self.tile(p, ui, rect, tile).filter(|_| interactive));
        }
        y += person_h + 30.0;
        y = heading(p, (icon::BOOK, "Play a story"), "A world, a cast, and you in the middle of it", (x, y, width));
        for (k, tile) in places.iter().enumerate() {
            let rect = Rect::new(x + k as f32 * (world_w + TILE_GAP), y, world_w, world_h);
            click = click.or(self.tile(p, ui, rect, tile).filter(|_| interactive));
        }
        y += world_h + 36.0;

        // The shortcuts, in a line, for whoever is new here.
        let shortcuts = [
            ("Search", format!("{PRIMARY_KEY}+K")),
            ("Home", format!("{PRIMARY_KEY}+N")),
            ("Settings", format!("{PRIMARY_KEY}+,")),
        ];
        // Each: its label, then its keys in a cap 12 wider than their text.
        let widths: Vec<(f32, f32)> = shortcuts
            .iter()
            .map(|(label, keys)| {
                (p.layout(label, theme::SMALL, None).width(), p.layout(keys, theme::TINY, None).width() + 12.0)
            })
            .collect();
        let total: f32 = widths.iter().map(|(label, cap)| label + 8.0 + cap).sum::<f32>() + 28.0 * 2.0;
        let mut sx = (cx - total * 0.5).round();
        for ((label, keys), (label_w, cap_w)) in shortcuts.iter().zip(widths) {
            let text = p.layout(label, theme::SMALL, None);
            p.text(&text, sx, y + (20.0 - text.height()) * 0.5, t.text_faint);
            keycap(p, keys, sx + label_w + 8.0 + cap_w, y);
            sx += label_w + 8.0 + cap_w + 28.0;
        }

        p.set_clip(clip);
        // Page Up and Down, and the wheel, over a window too low for it.
        scroll.page(ui, view);
        scroll.finish(ui, content_h + 40.0, view.h);
        scroll.bar(p, view, content_h + 40.0);
        self.home_scroll = scroll;

        match click {
            Some(Click::Continue(id)) => self.open(id, actions),
            Some(Click::Chat(character)) => self.chat_with(&character, false, actions),
            Some(Click::Play(world)) => self.play(world),
            Some(Click::Library(kind)) => self.show(Page::Library(kind)),
            Some(Click::Create(kind)) => {
                self.show(Page::Library(kind));
                self.library.new_form(kind);
            }
            Some(Click::Begin(pick)) => {
                // One at a time: another is being painted already.
                if self.starting.is_none() {
                    self.starting = Some(starter(pick).0);
                    actions.push(Action::AddStarter(pick));
                }
            }
            Some(Click::Import) => {
                self.show(Page::Library(Kind::Character));
                actions.push(Action::ImportCards);
            }
            None => {}
        }
    }

    /// Draws the way back into `latest`, the conversation gone on with
    /// last, in `rect`: its world's picture (or its partner's colours), who
    /// is there, and where it was left. Returns whether it was clicked.
    fn hero(&self, p: &mut Painter, ui: &mut Ui, rect: Rect, latest: &Conversation) -> bool {
        let t = p.theme;
        let radius = theme::RADIUS_LG;
        let hovered = ui.hovered(rect);
        let hover = ui.anim(id("home-hero"), hovered);
        let card = Rect::new(rect.x, rect.y - (2.0 * hover).round(), rect.w, rect.h);
        p.shadow(Rect::new(card.x, card.y + 10.0, card.w, card.h), fade(t.shadow, 0.5 + 0.5 * hover), radius, 26.0);
        let partner = latest.face();
        let world = latest.world.as_deref().and_then(|w| self.library.get(Kind::World, w));
        let mut faces = if latest.load == Load::Loaded { faces(&latest.cast) } else { latest.faces.clone() };
        if let Some(partner) = &partner {
            // A portrait stretched this wide shows a chin: they stand
            // before a landscape in their colour instead.
            let picture = self.library.chat_picture(partner, &t);
            portrait(p, Some(&picture), (&partner.name, &partner.color), card, radius);
            faces = vec![partner.clone()];
        } else {
            let picture = world.map(|w| self.library.world_picture(w));
            portrait(p, picture.as_deref(), (world.map_or("?", |w| w.name.as_str()), ""), card, radius);
        }
        shade(p, card, card.h * 0.86, radius);

        // Who is there, at the right, overlapping like a hand of cards.
        let side = if partner.is_some() { 118.0 } else { 46.0 };
        let step = if partner.is_some() { 0.0 } else { 34.0 };
        let mut fx = card.right() - 26.0 - side - step * faces.len().saturating_sub(1) as f32;
        let text_right = fx - 24.0;
        for face in &faces {
            let at = Rect::new(fx, card.bottom() - 24.0 - side, side, side);
            let ink = theme::character_color(&t, &face.name, &face.color);
            p.rect(Rect::new(at.x - 3.0, at.y - 3.0, side + 6.0, side + 6.0), fade(t.scrim, 0.95), side * 0.5 + 3.0);
            let path = self.library.portrait_path(&face.portrait);
            portrait(p, path.as_deref(), (&face.name, &face.color), at, side * 0.5);
            p.bordered(at, [0.0; 4], side * 0.5, 1.5, fade(ink, 0.9));
            fx += step;
        }

        // Where it was left: its name, then its place, then its last words.
        let place = world.map_or("", |w| w.name.as_str());
        let (title, about) = match (&partner, latest.title.as_str()) {
            (Some(partner), title) => (partner.name.as_str(), title),
            (None, "") => (if place.is_empty() { "New story" } else { place }, ""),
            (None, title) => (title, place),
        };
        let words = match latest.load {
            Load::Loaded if partner.is_some() => openrp_core::preview(latest.entries.iter().map(|e| &e.message)),
            Load::Loaded => latest.scene.clone(),
            _ => latest.preview.clone(),
        };
        let left = card.x + 26.0;
        let wrap = (text_right - left).max(120.0);
        let style = Style { font: FontId::SERIF_ITALIC, size: 14.5, line_height: 1.5 };
        let mut words = p.layout(&words, style, Some(wrap.min(520.0)));
        words.clamp(p.fonts, 2, wrap.min(520.0));
        let words_h = if words.width() > 0.0 { words.height() } else { 0.0 };
        let mut y = card.bottom() - 22.0 - words_h;
        p.text(&words, left, y, fade(t.on_scrim, 0.82));
        let mut title = p.layout(title, theme::DISPLAY, None);
        title.truncate(p.fonts, wrap);
        y -= title.height() + 4.0;
        p.text(&title, left, y, t.on_scrim);
        let when = super::ago(openrp_core::unix_now(), latest.updated);
        let when = if when == "now" { "just now".to_owned() } else { format!("{when} ago") };
        let kicker = if about.is_empty() { when } else { format!("{about}  ·  {when}") };
        let mut kicker = p.layout(&kicker, theme::SMALL, None);
        kicker.truncate(p.fonts, wrap);
        y -= kicker.height() + 2.0;
        p.text(&kicker, left, y, fade(t.on_scrim, 0.72));

        // A pill that says what a click does.
        let label = p.layout("Continue", theme::LABEL, None);
        let pill = Rect::new(card.x + 20.0, card.y + 18.0, label.width() + 46.0, 30.0);
        p.rect(pill, mix(fade(t.scrim, 0.9), t.on_scrim, 0.9 * hover), 15.0);
        let ink = mix(t.on_scrim, [t.scrim[0], t.scrim[1], t.scrim[2], 1.0], hover);
        icon::draw(p, icon::PLAY, (pill.x + 17.0, pill.y + 15.0), 13.0, ink);
        p.text(&label, pill.x + 30.0, pill.y + (30.0 - label.height()) * 0.5, ink);
        p.bordered(card, [0.0; 4], radius, 1.0, fade(t.on_scrim, 0.12 + 0.2 * hover));
        if hovered {
            ui.cursor = CursorIcon::Pointer;
        }
        ui.clicked(rect)
    }

    /// The library's characters as the home screen offers them: favourites,
    /// then those chatted with most lately, then the rest as listed.
    fn chat_candidates(&self) -> Vec<&Record> {
        let mut last: HashMap<String, u64> = HashMap::new();
        for conversation in self.conversations.iter().filter(|c| !c.is_fresh()) {
            if let Some(partner) = conversation.face() {
                let at = last.entry(partner.id).or_default();
                *at = (*at).max(conversation.updated);
            }
        }
        let mut characters: Vec<&Record> = self.library.list(Kind::Character).iter().collect();
        characters.sort_by_key(|c| (!c.favorite, std::cmp::Reverse(last.get(&c.id).copied().unwrap_or(0))));
        characters
    }

    /// Draws `tile` in `rect`; returns what clicking it asks for.
    fn tile(&self, p: &mut Painter, ui: &mut Ui, rect: Rect, tile: &Tile<'_>) -> Option<Click> {
        let t = p.theme;
        let radius = theme::RADIUS + 2.0;
        let key = match tile {
            Tile::Record(record, _) => id(("home", &record.id)),
            Tile::Starter(pick) => id(("home-starter", starter(*pick).0)),
            Tile::More(kind, _) => id(("home-more", kind.plural())),
        };
        let hovered = ui.hovered(rect);
        let hover = ui.anim(key, hovered);
        // Hovered, a tile lifts off the page.
        let card = Rect::new(rect.x, rect.y - (2.0 * hover).round(), rect.w, rect.h);
        if hover > 0.0 {
            p.shadow(Rect::new(card.x, card.y + 6.0, card.w, card.h), fade(t.shadow, hover), radius, 16.0);
        }
        let click = match tile {
            Tile::Record(record, kind) => {
                let path = self.library.picture(*kind, record);
                portrait(p, path.as_deref(), (&record.name, &record.color), card, radius);
                let band = Rect::new(card.x, card.bottom() - BAND, card.w, BAND);
                shade(p, card, BAND + 44.0, radius);
                let mut name = p.layout(&record.name, theme::LABEL, None);
                name.truncate(p.fonts, card.w - 20.0);
                p.text(&name, band.x + 10.0, band.y + (BAND - name.height()) * 0.5, t.on_scrim);
                let ink =
                    if record.favorite { t.accent } else { theme::character_color(&t, &record.name, &record.color) };
                let border = mix(t.border, ink, 0.25 + 0.5 * hover);
                p.bordered(card, [0.0; 4], radius, 1.0, border);
                if record.favorite {
                    p.label("★", Style::regular(13.0), card.right() - 22.0, card.y + 8.0, t.accent);
                }
                if *kind == Kind::World { Click::Play(record.id.clone()) } else { Click::Chat(record.id.clone()) }
            }
            Tile::Starter(pick) => {
                let (name, line, color, path) = starter(*pick);
                let line = if self.starting == Some(name) { "Getting ready…" } else { line };
                portrait(p, Some(&path), (name, color), card, radius);
                shade(p, card, BAND + 64.0, radius);
                let mut line = p.layout(line, theme::TINY, Some(card.w - 20.0));
                line.clamp(p.fonts, 2, card.w - 20.0);
                let mut y = card.bottom() - 10.0 - line.height();
                p.text(&line, card.x + 10.0, y, fade(t.on_scrim, 0.72));
                let mut name = p.layout(name, theme::LABEL, None);
                name.truncate(p.fonts, card.w - 20.0);
                y -= name.height() + 1.0;
                p.text(&name, card.x + 10.0, y, t.on_scrim);
                let ink = if color.is_empty() { t.accent } else { theme::character_color(&t, "", color) };
                p.bordered(card, [0.0; 4], radius, 1.0, mix(t.border, ink, 0.25 + 0.5 * hover));
                Click::Begin(*pick)
            }
            Tile::More(kind, total) => {
                p.bordered(
                    card,
                    mix(t.surface, t.hover, hover * 0.6),
                    radius,
                    1.0,
                    mix(t.border, t.border_strong, hover),
                );
                let glyph = if *total == 0 { icon::PLUS } else { icon::ELLIPSIS };
                let mid = card.y + card.h * 0.5;
                icon::draw(p, glyph, (card.x + card.w * 0.5, mid - 12.0), 18.0, mix(t.text_muted, t.text, hover));
                let label = match (kind, total) {
                    (Kind::Character, 0) => "New character".to_owned(),
                    (Kind::World, 0) => "New world".to_owned(),
                    (_, total) => format!("All {total}"),
                };
                let text = p.layout(&label, theme::SMALL, None);
                p.text(&text, card.x + (card.w - text.width()) * 0.5, mid + 4.0, t.text_muted);
                if *total == 0 { Click::Create(*kind) } else { Click::Library(*kind) }
            }
        };
        if hovered {
            ui.cursor = CursorIcon::Pointer;
            if ui.clicked(rect) {
                return Some(click);
            }
        }
        // With no characters yet, cards from other apps are one click away.
        if let Tile::More(Kind::Character, 0) = tile {
            let link = p.layout("or import a card", theme::TINY, None);
            let at =
                Rect::new(rect.x + (rect.w - link.width()) * 0.5 - 4.0, rect.bottom() + 6.0, link.width() + 8.0, 18.0);
            let over = ui.hovered(at);
            p.text(&link, at.x + 4.0, at.y + (at.h - link.height()) * 0.5, if over { t.text } else { t.text_faint });
            if over {
                ui.cursor = CursorIcon::Pointer;
                if ui.clicked(at) {
                    return Some(Click::Import);
                }
            }
        }
        None
    }
}

/// A starter's name, line, colour (a world has none) and picture.
fn starter(pick: Pick) -> (&'static str, &'static str, &'static str, String) {
    match pick {
        Pick::Person(person) => (person.name, person.line, person.color, person.picture()),
        Pick::Place(place) => (place.name, place.line, "", place.picture()),
    }
}

/// Draws a row's heading at `(x, y)` across `width`: an icon and a title,
/// and what it is for, faint, at the right. Returns where the row starts.
fn heading(p: &mut Painter, (glyph, title): (char, &str), about: &str, (x, y, width): (f32, f32, f32)) -> f32 {
    let t = p.theme;
    icon::draw(p, glyph, (x + 8.0, y + 10.0), 16.0, t.text_muted);
    let label = p.layout(title, theme::HEADING, None);
    p.text(&label, x + 26.0, y + (20.0 - label.height()) * 0.5, t.text);
    let mut about = p.layout(about, theme::SMALL, None);
    about.truncate(p.fonts, (width - label.width() - 48.0).max(0.0));
    p.text(&about, x + width - about.width(), y + (20.0 - about.height()) * 0.5, t.text_faint);
    y + 20.0 + 14.0
}
