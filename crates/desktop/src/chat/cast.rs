//! Stories: Play starts one in a world, and its cast is the characters
//! taking part. A cast member is present (in the current scene) or absent
//! (part of the story, elsewhere). Members are copies: what the library
//! does later never changes a story.
//!
//! The cast panel, beside the story (or over it, in a narrow window; the
//! header's Cast button shows and hides it), holds everything the story is
//! made of: the world's banner, the scene (set by the model, or by clicking
//! it), the buttons opening the memories and the direction, who the user
//! plays, and the cast, in the scene and elsewhere. What is on the mind of
//! someone in the scene ([`CastMember::mind`]) takes the place of the line
//! about them, so a crowd takes no more room; hovering tells it whole, on a
//! card beside the panel. Clicking a member moves
//! them into the scene or out of it; their ⋯ menu edits them, stores them
//! in Characters or deletes them (see `dialog.rs`). Its footer opens the
//! picker that adds characters from the library, or creates or generates
//! one.
//!
//! A story nobody has written in yet opens with a greeting: the first
//! message of the first character in the scene whose library character has
//! one, the others to swipe to (see [`Chat::greet`]).

use openrp_core::{CastMember, Mode, Player, Role, StoredMessage, macros};
use winit::window::CursorIcon;

use super::{Chat, Conversation, Entry, Load, Menu, MenuItem, Page, memories_label, tools};
use crate::app::Action;
use crate::library::{Kind, Record, portrait, shade, summary};
use crate::look::InnerLife;
use crate::paint::{Painter, Rect, fade, mix};
use crate::text::{FontId, Style};
use crate::theme;
use crate::ui::{ButtonStyle, Ui, button, icon, icon_button, id};

/// Width of the cast panel.
const PANEL_W: f32 = 300.0;
/// Narrowest the story gets beside a docked panel; narrower, it floats.
const STAGE_MIN: f32 = 620.0;
/// Height of a cast member's row.
const MEMBER_H: f32 = 56.0;
/// Side of a portrait in the panel.
const FACE: f32 = 38.0;
/// Height of the footer holding the add button.
const FOOTER_H: f32 = 64.0;
/// Height of the world's banner atop the panel.
const BANNER_H: f32 = 132.0;
/// How far text sits inside the panel's boxes: a row's portrait inset.
const TEXT_INSET: f32 = 8.0;
/// What is on a member's mind, in their row: the story's own voice.
const MIND: Style = Style { font: FontId::SERIF_ITALIC, ..theme::SMALL };
/// The same told whole, on the card beside the panel.
const MIND_WHOLE: Style = Style { font: FontId::SERIF_ITALIC, size: 14.5, line_height: 1.5 };
/// Most lines the card holds.
const MIND_LINES: usize = 10;
/// Width of that card.
const MIND_W: f32 = 280.0;
/// Most lines of the scene the panel shows.
const SCENE_LINES: f32 = 5.0;

/// What was clicked on a cast member's row.
#[derive(Clone, Copy)]
enum RowClick {
    /// The row: move them into the scene or out of it.
    Move,
    /// Their menu, opened from these dots.
    Menu(Rect),
}

impl Chat {
    /// Whether Home is what the page shows.
    fn at_home(&self) -> bool {
        let empty = |c: &Conversation| c.is_fresh() && c.world.is_none() && !c.roleplay();
        self.page == Page::Chat && self.open_conversation().is_none_or(empty)
    }

    /// Starts a story in `world` and shows it.
    pub(super) fn play(&mut self, world: String) {
        self.new_conversation();
        self.current().world = Some(world);
    }

    /// Starts a story in `world` with the character Play was pressed for
    /// in the scene; their greeting opens it once the user says who they are.
    pub(super) fn play_character_in(&mut self, world: String, actions: &mut Vec<Action>) {
        let id = std::mem::take(&mut self.play_character);
        let Some(member) = self.library.get(Kind::Character, &id).map(cast_member) else { return };
        self.play(world);
        self.change_cast(actions, |cast| cast.push(member));
    }

    /// Opens the chat with library character `id`: the latest one with them,
    /// or a new one when there is none (or `fresh` asks for one, from the
    /// chat open now, whose direction, model and effort it goes on with). A
    /// new chat begins at once as the user's starred persona (or their only
    /// one), with the character's greeting; without one, it first asks
    /// who the user is.
    pub(super) fn chat_with(&mut self, id: &str, fresh: bool, actions: &mut Vec<Action>) {
        let Some(member) = self.library.get(Kind::Character, id).map(cast_member) else { return };
        let latest = self
            .conversations
            .iter()
            .filter(|c| !c.is_fresh() && c.face().is_some_and(|p| p.id == id))
            .max_by_key(|c| c.updated)
            .map(|c| c.id);
        if let Some(conversation) = latest.filter(|_| !fresh) {
            self.open(conversation, actions);
            return;
        }
        let current = self.current();
        let direction =
            fresh.then(|| (current.note.clone(), current.direction, current.model.clone(), current.reasoning));
        self.new_conversation();
        let personas = self.library.list(Kind::Persona);
        let persona = self.library.default_persona().or(if personas.len() == 1 { personas.first() } else { None });
        let player = persona.map(|r| Player {
            name: r.name.clone(),
            description: r.description.clone(),
            portrait: r.portrait.clone(),
            color: r.color.clone(),
            ..Player::default()
        });
        let conversation = self.current();
        (conversation.mode, conversation.cast) = (Mode::Chat, vec![member]);
        if let Some(direction) = direction {
            (conversation.note, conversation.direction, conversation.model, conversation.reasoning) = direction;
        }
        if let Some(player) = player {
            conversation.player = Some(player);
            actions.push(Action::SaveSession(conversation.to_session()));
            self.greet(actions);
        }
    }

    /// A starter picked on Home was made: it joins the library, and the
    /// chat with them, or a story in the world with its cast, begins, unless
    /// the user went elsewhere meanwhile.
    pub fn starter_made(&mut self, made: crate::starters::Made, actions: &mut Vec<Action>) {
        use crate::starters::Pick;
        let waiting = self.starting.take().is_some();
        self.library.add_starter(made.characters, made.world, actions);
        if !waiting || !self.at_home() {
            return;
        }
        match made.pick {
            Pick::Person(person) => self.chat_with(&person.id(), false, actions),
            Pick::Place(place) => {
                self.play(place.id());
                let members: Vec<CastMember> =
                    place.cast().filter_map(|p| self.library.get(Kind::Character, &p.id()).map(cast_member)).collect();
                self.change_cast(actions, |cast| cast.extend(members));
            }
        }
    }

    /// Opens the story with a greeting, if nobody has written in it yet:
    /// the first message of the first member in the scene whose library
    /// character has one, as their bubble (their other greetings are kept
    /// to swipe to). `{{user}}` and `{{char}}` are filled in.
    pub(super) fn greet(&mut self, actions: &mut Vec<Action>) {
        let id = self.next_id();
        let library = &self.library;
        let Some(conversation) = self.conversations.iter_mut().find(|c| c.id == self.current) else { return };
        let Some(player) = conversation.player.as_ref().map(|p| p.name.clone()) else { return };
        if !conversation.entries.is_empty() || !conversation.roleplay() || conversation.load != Load::Loaded {
            return;
        }
        let greeter = conversation.cast.iter().filter(|m| m.present).find_map(|m| {
            let greetings = &library.get(Kind::Character, &m.id)?.greetings;
            (!greetings.is_empty()).then(|| (m.name.clone(), greetings.clone()))
        });
        let Some((name, greetings)) = greeter else { return };
        // A chat's replies are plain text; a story's, speak calls.
        let chat = conversation.is_chat();
        let say = |g: &String| {
            let text = macros(g, Some(&name), &player).into_owned();
            if chat { StoredMessage::new(Role::Assistant, text) } else { tools::greeting(&name, &text) }
        };
        let mut opening: Vec<StoredMessage> = greetings.iter().map(say).collect();
        let mut first = opening.remove(0);
        first.swipes = opening.into_iter().map(|m| vec![m]).collect();
        conversation.entries.push(Entry::new(id, first));
        actions.push(Action::SaveSession(conversation.to_session()));
    }

    /// The system prompt for conversation `id`: its world (as the library
    /// has it now), who the user plays, and its cast.
    pub(super) fn instructions(&self, id: u64) -> String {
        let Some(conversation) = self.conversations.iter().find(|c| c.id == id) else {
            return String::new();
        };
        // A story stays a story even before the library has loaded its world.
        let world = conversation.world.as_deref().map(|w| {
            self.library
                .get(Kind::World, w)
                .map_or(("this world", "", &[][..]), |w| (w.name.as_str(), w.description.as_str(), w.lore.as_slice()))
        });
        if let Some(partner) = conversation.chat_partner() {
            return super::stream::chat_prompt(partner, conversation.player.as_ref(), world);
        }
        let cast = conversation.prompt_cast.as_deref().unwrap_or(&conversation.cast);
        super::stream::story_prompt(world, conversation.player.as_ref(), cast, self.look.minds())
    }

    /// The story state sent after the latest message of conversation `id`:
    /// its scene, who is in it, the lore its latest turns mention, memories
    /// and direction. `None` outside a story.
    pub(super) fn state(&self, id: u64) -> Option<String> {
        let conversation = self.conversations.iter().find(|c| c.id == id)?;
        if !conversation.roleplay() {
            return None;
        }
        let past = self.past(conversation);
        if let Some(partner) = conversation.chat_partner() {
            let direction = (conversation.direction, conversation.note.as_str());
            return Some(super::stream::chat_state(&partner.name, &past, direction));
        }
        // Whom the user's latest message names who is not cast yet.
        let said = conversation.entries.iter().rev().find(|e| e.message.role == Role::User && !e.message.failed);
        let newcomers = said.filter(|e| !super::steer::is_nudge(&e.message.content)).map_or_else(Vec::new, |e| {
            super::names::unknown(&e.message.content, &conversation.cast, conversation.player.as_ref())
        });
        let since = super::stream::cast_since(conversation.prompt_cast.as_deref(), &conversation.cast);
        Some(super::stream::story_state(
            (conversation.player.as_ref().map(|p| p.name.as_str()), &newcomers),
            (&conversation.cast, &since, self.look.minds()),
            &past,
            &conversation.scene,
            (conversation.direction, &conversation.note),
        ))
    }

    /// What `conversation`'s next request brings back from outside the
    /// turns the model reads word for word, for what its latest turns are
    /// about: lore, memories, moments a summary replaced, and the phrases
    /// its replies wore out.
    pub(super) fn past(&self, conversation: &Conversation) -> super::stream::Past {
        let world = conversation.world.as_deref().and_then(|w| self.library.get(Kind::World, w));
        let world_lore = world.map_or(&[][..], |w| w.lore.as_slice());
        let user = conversation.player.as_ref().map_or("the user", |p| p.name.as_str());
        let partner = conversation.chat_partner();
        let partner_name = partner.map(|m| m.name.as_str());
        // What the latest turns are about calls back the rest.
        let from = super::stream::lore_start(&conversation.entries);
        let recent: Vec<StoredMessage> = conversation.entries[from..].iter().map(|e| e.message.clone()).collect();
        let said = tools::transcript(&recent, user, partner_name, usize::MAX);
        let text = format!("{}\n{said}", conversation.scene);
        super::stream::Past {
            lore: super::stream::lore_in_play(world_lore, &conversation.cast, &text, user),
            memories: super::recall::relevant(&conversation.memories, &text),
            recalled: super::recall::recalled(
                &super::stream::summarised(&conversation.entries, user, partner_name),
                &said,
            ),
            worn: super::echo::worn(&super::stream::latest_replies(&conversation.entries, partner_name)),
        }
    }

    /// Library characters that can still join the open story, favourites
    /// first.
    pub(super) fn cast_choices(&self) -> Vec<&Record> {
        let Some(conversation) = self.open_conversation() else { return Vec::new() };
        let cast = |id: &str| conversation.cast.iter().any(|m| m.id == id);
        let mut choices: Vec<&Record> = self.library.list(Kind::Character).iter().filter(|c| !cast(&c.id)).collect();
        choices.sort_by_key(|c| !c.favorite);
        choices
    }

    /// The cast picker's footer buttons; the last closes it.
    pub(super) fn library_menu_footer() -> Vec<&'static str> {
        vec!["Create…", "Generate…", "Library", "Done"]
    }

    /// Applies footer button `index` of the cast picker.
    pub(super) fn library_footer_picked(&mut self, index: usize) {
        self.menu = None;
        match index {
            0 => self.create_member(),
            1 => self.generate_member(),
            2 => self.show(Page::Library(Kind::Character)),
            _ => {}
        }
    }

    /// Adds row `index` of the cast picker to the story. The picker stays
    /// open to add more (whoever joined leaves the list), its search
    /// cleared for the next.
    pub(super) fn library_menu_picked(&mut self, index: usize, actions: &mut Vec<Action>) {
        if let Some(member) = self.cast_choices().into_iter().nth(index).map(cast_member) {
            self.change_cast(actions, |cast| cast.push(member));
            // The first to join a story nobody wrote in yet may open it.
            self.greet(actions);
            self.menu_query.take();
            (self.menu_pick, self.menu_keyed) = (0, false);
        }
        self.menu = Some(Menu::CastLibrary);
    }

    /// Rows of cast member `member`'s menu: editing them first; storing them
    /// updates the library character they were cast from, if there is one.
    pub(super) fn member_menu(&mut self, member: usize) -> Vec<MenuItem> {
        let id = self.current().cast.get(member).map_or_default(|m| m.id.clone());
        let store = if self.library.get(Kind::Character, &id).is_some() {
            "Update in Characters"
        } else {
            "Store in Characters"
        };
        vec![
            MenuItem::new("Edit…", "In this story"),
            MenuItem::new(store, "For other stories"),
            MenuItem::new("Delete", "From this story"),
        ]
    }

    /// Applies row `index` of cast member `member`'s menu.
    pub(super) fn member_menu_picked(&mut self, member: usize, index: usize, actions: &mut Vec<Action>) {
        match index {
            0 => self.edit_member(member),
            1 => {
                if let Some(m) = self.current().cast.get(member).cloned() {
                    self.library.store_character(&m, actions);
                }
            }
            _ if member < self.current().cast.len() => self.change_cast(actions, |cast| {
                cast.remove(member);
            }),
            _ => {}
        }
    }

    /// Changes the open story's cast, saving it unless nothing was written yet.
    fn change_cast(&mut self, actions: &mut Vec<Action>, change: impl FnOnce(&mut Vec<CastMember>)) {
        let conversation = self.current();
        change(&mut conversation.cast);
        conversation.save(actions);
    }

    /// Where the cast panel goes in `area` (the window right of the
    /// sidebar), if it shows: on the window beside the story's canvas when
    /// there is room for both (`true`), else floating over the canvas, below
    /// its header. It shows for a story once read, when the user opened it,
    /// or by itself when docked.
    pub(super) fn cast_panel(&self, area: Rect) -> Option<(Rect, bool)> {
        let conversation = self.open_conversation()?;
        if !conversation.is_story() || conversation.load != Load::Loaded {
            return None;
        }
        let docked = area.w - PANEL_W >= STAGE_MIN;
        let (top, bottom) = (area.y, area.bottom() - theme::GAP);
        let rect = if docked {
            Rect::new(area.right() - PANEL_W, top, PANEL_W, bottom - top)
        } else {
            let top = top + theme::HEADER_HEIGHT;
            Rect::new(area.right() - theme::GAP - PANEL_W, top, PANEL_W, bottom - top)
        };
        self.cast_open.unwrap_or(docked).then_some((rect, docked))
    }

    /// Shows the cast panel if it is hidden in `area`, or hides it.
    pub(super) fn toggle_cast(&mut self, area: Rect) {
        self.cast_open = Some(self.cast_panel(area).is_none());
        if matches!(self.menu, Some(Menu::Member(_))) {
            self.menu = None;
        }
    }

    /// Draws the header's button that shows or hides the cast panel,
    /// ending at `right` in `bar`; `open` while the panel shows. Returns it
    /// and whether it was clicked; `None` outside a story.
    pub(super) fn draw_cast_button(
        &mut self,
        p: &mut Painter,
        ui: &mut Ui,
        (bar, right): (Rect, f32),
        open: bool,
    ) -> Option<(Rect, bool)> {
        let conversation = self.open_conversation()?;
        if !conversation.is_story() || conversation.load != Load::Loaded {
            return None;
        }
        let rect = Rect::new(right - 32.0, bar.y + (bar.h - 32.0) * 0.5, 32.0, 32.0);
        let glyph = if open { icon::PANEL_CLOSE } else { icon::PANEL_OPEN };
        Some((rect, icon_button(p, ui, rect, glyph, true)))
    }

    /// Draws the cast panel in `panel`, `docked` or not (see
    /// [`Chat::cast_panel`]), and applies what was clicked in it. Returns
    /// the anchor of the open member's menu.
    pub(super) fn draw_cast_panel(
        &mut self,
        p: &mut Painter,
        ui: &mut Ui,
        (panel, docked): (Rect, bool),
        actions: &mut Vec<Action>,
    ) -> Rect {
        let t = p.theme;
        let conversation = self.current();
        let cast = conversation.cast.clone();
        let player = conversation.player.clone();
        let scene = conversation.scene.split_whitespace().collect::<Vec<_>>().join(" ");
        let memories = conversation.memories.len();
        let reviewing = conversation.reviewing.is_some();
        let world = conversation.world.clone();
        let world = world.as_deref().and_then(|w| self.library.get(Kind::World, w));
        let world_name = world.map_or("A deleted world".to_owned(), |w| w.name.clone());
        let banner = world.map(|w| self.library.world_picture(w));
        // The persona the user plays, for the note that tells it apart.
        let persona_note = player.as_ref().and_then(|player| {
            let personas = self.library.list(Kind::Persona);
            let same = |r: &&Record| r.name == player.name && r.description == player.description;
            personas.iter().find(same).or_else(|| self.library.persona_named(&player.name)).map(|r| r.comment.clone())
        });

        // Docked, it lies on the window; floating, it is a card over the story.
        if !docked {
            p.shadow(Rect::new(panel.x, panel.y + 8.0, panel.w, panel.h - 8.0), t.shadow, theme::RADIUS, 24.0);
            p.bordered(panel, t.panel, theme::RADIUS, 1.0, t.border_strong);
        }
        let footer = Rect::new(panel.x, panel.bottom() - FOOTER_H, panel.w, FOOTER_H);
        // Boxes sit `GAP` from every edge, like the canvas and the sidebar's
        // rows; docked, the top and bottom ones are flush with the canvas's.
        // Floating, the body sits inside the card's border.
        let (inset, pad) = if docked { (0.0, 0.0) } else { (1.0, theme::GAP) };
        let body = Rect::new(panel.x + inset, panel.y + inset, panel.w - 2.0 * inset, footer.y - panel.y - inset);
        if ui.hovered(body) {
            self.cast_scroll += ui.scroll;
            ui.scroll = 0.0;
        }
        self.cast_scroll = self.cast_scroll.clamp(0.0, (self.cast_content_h - body.h).max(0.0));
        let interactive = body.contains(ui.mouse);
        let open_minds = self.look.inner_life == InnerLife::Shown;
        let (x, content_w) = (panel.x + theme::GAP, panel.w - 2.0 * theme::GAP);
        // Text lines up with what is inside the boxes: a row's portrait.
        let tx = x + TEXT_INSET;
        let clip = p.push_clip(body);
        let top = body.y + pad - self.cast_scroll.round();
        let mut y = top;

        // The world: its picture with its name over it, or its name alone.
        if let Some(path) = &banner {
            let rect = Rect::new(x, y, content_w, BANNER_H);
            portrait(p, Some(path), (&world_name, ""), rect, theme::RADIUS + 2.0);
            let band = Rect::new(x, rect.bottom() - 38.0, content_w, 38.0);
            shade(p, rect, 80.0, theme::RADIUS + 2.0);
            let style = Style { font: FontId::SERIF_BOLD, size: 17.0, line_height: 1.3 };
            let mut name = p.layout(&world_name, style, None);
            name.truncate(p.fonts, content_w - 24.0);
            p.text(&name, band.x + 12.0, band.y + (band.h - name.height()) * 0.5, t.on_scrim);
            p.bordered(rect, [0.0; 4], theme::RADIUS + 2.0, 1.0, fade(t.border_strong, 0.6));
            y += BANNER_H + 18.0;
        } else {
            let style = Style { font: FontId::SERIF_BOLD, size: 19.0, line_height: 1.3 };
            let mut name = p.layout(&world_name, style, None);
            name.truncate(p.fonts, content_w - 2.0 * TEXT_INSET);
            p.text(&name, tx, y, t.text);
            y += name.height() + 14.0;
        }

        // The scene, in the story's serif; clicking it edits it.
        y = caption(p, "Scene", tx, y);
        let (text, style, color) = if scene.is_empty() {
            ("Not set yet. The AI sets it as the story starts; click to set it yourself.", theme::SMALL, t.text_faint)
        } else {
            (scene.as_str(), theme::SCENE, t.text)
        };
        let layout = p.layout(text, style, Some(content_w - 24.0));
        let text_h = layout.height().min(layout.line_height() * SCENE_LINES);
        let card = Rect::new(x, y, content_w, text_h + 22.0);
        let hovered = interactive && ui.hovered(card);
        let hover = ui.anim(id("cast-scene"), hovered);
        p.bordered(
            card,
            mix(t.surface, t.hover, hover * 0.5),
            theme::RADIUS,
            1.0,
            mix(t.border, t.border_strong, hover),
        );
        let saved = p.push_clip(Rect::new(card.x, card.y + 11.0, card.w, text_h));
        p.text(&layout, card.x + 12.0, card.y + 11.0, color);
        p.set_clip(saved);
        let edit_scene = hovered && ui.clicked(card);
        if hovered {
            ui.cursor = CursorIcon::Pointer;
        }
        y = card.bottom() + 10.0;

        // What the story remembers, and how the user directs it.
        let memory_label = memories_label(memories, reviewing);
        let half = ((content_w - 8.0) * 0.5).floor();
        // Always drawn enabled; only a click inside the panel's body counts.
        let open_memories =
            button(p, ui, Rect::new(x, y, half, 30.0), &memory_label, ButtonStyle::Secondary, true) && interactive;
        let note_rect = Rect::new(x + content_w - half, y, half, 30.0);
        let open_note = button(p, ui, note_rect, "Direction", ButtonStyle::Secondary, true) && interactive;
        y += 30.0 + 24.0;

        // Who the user plays; clicking edits them.
        y = caption(p, "You", tx, y);
        let row = Rect::new(x, y, content_w, MEMBER_H);
        let mut edit_you = false;
        if let Some(player) = &player {
            let hovered = interactive && ui.hovered(row);
            let hover = ui.anim(id("cast-you"), hovered);
            p.rect(row, fade(t.hover, hover), theme::RADIUS);
            let note = persona_note.filter(|n| !n.is_empty()).unwrap_or_else(|| "Your character".to_owned());
            let path = self.library.portrait_path(&player.portrait);
            person(p, row, (&player.name, &player.color, path.as_deref(), &note), (true, false, row.right() - 8.0));
            if hovered {
                ui.cursor = CursorIcon::Pointer;
                edit_you = ui.clicked(row);
            }
        } else {
            let hint = p.layout("Not chosen yet: say who you are to begin.", theme::SMALL, None);
            p.text(&hint, tx, y + (MEMBER_H - hint.height()) * 0.5, t.text_faint);
        }
        y += MEMBER_H + 18.0;

        // The cast: who is here, then who is elsewhere.
        let (mut clicked, mut anchor) = (None, None);
        // Whose mind is read, from which row, and how far its card faded in.
        let mut read: Option<(usize, Rect, f32)> = None;
        let (present, absent): (Vec<usize>, Vec<usize>) = (0..cast.len()).partition(|&i| cast[i].present);
        for (title, members, here) in [("In the scene", &present, true), ("Elsewhere", &absent, false)] {
            if !here && members.is_empty() {
                continue;
            }
            // The hint shows while the mouse is over the panel.
            if here && !cast.is_empty() && interactive {
                let hint = p.layout("Click to move in or out", theme::TINY, None);
                p.text(&hint, x + content_w - TEXT_INSET - hint.width(), y, t.text_faint);
            }
            y = caption(p, &format!("{title} · {}", members.len()), tx, y);
            if members.is_empty() {
                let text = if cast.is_empty() {
                    "No one yet. Add characters from your library, or just say who you meet: the AI creates them."
                } else {
                    "No one is here. Bring someone in, or say who you meet."
                };
                let hint = p.layout(text, theme::SMALL, Some(content_w - 2.0 * TEXT_INSET));
                p.text(&hint, tx, y + 2.0, t.text_faint);
                y += hint.height() + 18.0;
                continue;
            }
            for &index in members {
                let member = &cast[index];
                let row = Rect::new(x, y, content_w, MEMBER_H);
                y += MEMBER_H + 2.0;
                if row.bottom() < body.y || row.y > body.bottom() {
                    continue;
                }
                let menu_open = self.menu == Some(Menu::Member(index));
                let hovered = interactive && ui.hovered(row);
                let hover = ui.anim(id(("cast", &member.id)), hovered || menu_open);
                p.rect(row, fade(t.hover, hover), theme::RADIUS);
                // On hover: their menu.
                let dots = Rect::new(row.right() - 34.0, row.y + (MEMBER_H - 26.0) * 0.5, 26.0, 26.0);
                let controls = hovered || menu_open;
                let text_right = if controls { dots.x - 6.0 } else { row.right() - 8.0 };
                // What is on their mind, while they are here; else who they are.
                let thinking = here && open_minds && !member.mind.is_empty();
                let about = summary(&member.name, &member.description);
                let about = if thinking { &member.mind } else { about.as_deref().unwrap_or("No description yet") };
                if thinking && hovered && self.menu.is_none() {
                    read = Some((index, row, hover));
                }
                let path = self.library.portrait_path(&member.portrait);
                person(p, row, (&member.name, &member.color, path.as_deref(), about), (here, thinking, text_right));
                if controls {
                    let on_dots = ui.hovered(dots);
                    p.rect(dots, fade(t.active, if on_dots || menu_open { 1.0 } else { 0.0 }), theme::RADIUS_SM);
                    for i in 0..3 {
                        let dot = Rect::new(dots.x + 7.75 + 4.0 * i as f32, dots.y + 11.75, 2.5, 2.5);
                        p.rect(dot, if on_dots || menu_open { t.text } else { t.text_muted }, 1.25);
                    }
                    if on_dots && ui.clicked(dots) {
                        clicked = Some((index, RowClick::Menu(dots)));
                    }
                }
                if menu_open {
                    anchor = Some(dots);
                }
                if hovered {
                    ui.cursor = CursorIcon::Pointer;
                    if !dots.contains(ui.mouse) && ui.clicked(row) {
                        clicked = Some((index, RowClick::Move));
                    }
                }
            }
            y += 16.0;
        }
        p.set_clip(clip);
        self.cast_content_h = y - top + 8.0;
        if let Some((index, row, shown)) = read {
            let member = &cast[index];
            let about = summary(&member.name, &member.description);
            mind_card(p, (panel, row), member, about.as_deref(), shown);
        }

        // The footer: adding characters, with the list fading out above it.
        p.gradient(Rect::new(body.x, footer.y - 24.0, body.w, 24.0), fade(t.panel, 0.0), t.panel, 0.0);
        let add = Rect::new(x, footer.bottom() - pad - 36.0, content_w, 36.0);
        if button(p, ui, add, "+  Add characters", ButtonStyle::Secondary, true) {
            self.toggle_menu(Menu::CastLibrary);
        }

        if edit_scene {
            self.edit_scene();
        } else if open_memories {
            self.edit_memories();
        } else if open_note {
            self.edit_direction();
        } else if edit_you {
            self.edit_player();
        } else if let Some((index, click)) = clicked {
            match click {
                RowClick::Move => self.change_cast(actions, |cast| cast[index].present = !cast[index].present),
                RowClick::Menu(dots) => {
                    self.toggle_menu(Menu::Member(index));
                    // Anchored at once, so its first click counts as inside it.
                    anchor = Some(dots);
                }
            }
        }
        // A member's menu closes once their row scrolls out of sight.
        if anchor.is_none() && matches!(self.menu, Some(Menu::Member(_))) {
            self.menu = None;
        }
        anchor.unwrap_or_default()
    }
}

/// Draws a small caption (`Scene`, `You`, `In the scene · 3`) at `(x, y)`;
/// returns where what it heads starts.
fn caption(p: &mut Painter, text: &str, x: f32, y: f32) -> f32 {
    let t = p.theme;
    p.label(&text.to_uppercase(), Style { size: 10.5, ..theme::CAPTION }, x, y, t.text_faint);
    y + 22.0
}

/// Draws a person's row inside `row`: their portrait ringed in their colour
/// (`color`, or one from their name; faded while they are not `here`),
/// their name and a line about them (what they are `thinking`, in the
/// story's voice), which ends at `right`.
fn person(
    p: &mut Painter,
    row: Rect,
    (name, color, path, about): (&str, &str, Option<&str>, &str),
    (here, thinking, right): (bool, bool, f32),
) {
    let t = p.theme;
    let ink = theme::character_color(&t, name, color);
    let face = Rect::new(row.x + 8.0, row.y + (row.h - FACE) * 0.5, FACE, FACE);
    portrait(p, path, (name, color), face, FACE * 0.5);
    let ring = Rect::new(face.x - 2.5, face.y - 2.5, FACE + 5.0, FACE + 5.0);
    if here {
        p.bordered(ring, [0.0; 4], ring.w * 0.5, 1.5, fade(ink, 0.8));
    } else {
        // Elsewhere: the face fades into the panel.
        p.rect(face, fade(t.panel, 0.55), FACE * 0.5);
        p.bordered(ring, [0.0; 4], ring.w * 0.5, 1.0, t.border_strong);
    }
    let text_x = face.right() + 12.0;
    let width = (right - text_x).max(24.0);
    let mut label = p.layout(name, theme::LABEL, None);
    label.truncate(p.fonts, width);
    let mut line = p.layout(about, if thinking { MIND } else { theme::SMALL }, None);
    line.truncate(p.fonts, width);
    let block = label.height() + 2.0 + line.height();
    let top = row.y + (row.h - block) * 0.5;
    p.text(&label, text_x, top, if here { t.text } else { t.text_muted });
    let color = if thinking { mix(t.text_muted, ink, 0.35) } else { t.text_faint };
    p.text(&line, text_x, top + label.height() + 2.0, color);
}

/// Draws the card telling what is on `member`'s mind whole, under who they
/// are (`about`): left of the cast `panel`, level with their `row`, faded in
/// as far as `shown`.
fn mind_card(p: &mut Painter, (panel, row): (Rect, Rect), member: &CastMember, about: Option<&str>, shown: f32) {
    let t = p.theme;
    let ink = theme::character_color(&t, &member.name, &member.color);
    let wrap = MIND_W - 32.0;
    let mut who = p.layout(about.unwrap_or_default(), theme::SMALL, Some(wrap));
    who.clamp(p.fonts, 3, wrap);
    let who_h = if about.is_some() { who.height() + 10.0 } else { 0.0 };
    let mut mind = p.layout(&member.mind, MIND_WHOLE, Some(wrap));
    mind.clamp(p.fonts, MIND_LINES, wrap);
    let h = who_h + mind.height() + 28.0;
    let y = row.y.min(panel.bottom() - h - 12.0).max(panel.y + 12.0).round();
    let card = Rect::new(panel.x - theme::GAP - MIND_W, y, MIND_W, h);
    p.shadow(Rect::new(card.x, card.y + 6.0, card.w, card.h - 6.0), fade(t.shadow, shown), theme::RADIUS, 20.0);
    p.bordered(card, fade(t.surface, shown), theme::RADIUS, 1.0, fade(t.border_strong, shown));
    if about.is_some() {
        p.text(&who, card.x + 16.0, card.y + 14.0, fade(t.text_muted, shown));
    }
    p.text(&mind, card.x + 16.0, card.y + 14.0 + who_h, fade(mix(t.text, ink, 0.35), shown));
}

/// A library character as a story's cast member, in the scene: a copy, so
/// the story keeps them whatever the library does later.
fn cast_member(character: &Record) -> CastMember {
    CastMember {
        id: character.id.clone(),
        name: character.name.clone(),
        description: character.description.clone(),
        portrait: character.portrait.clone(),
        color: character.color.clone(),
        examples: character.examples.clone(),
        lore: character.lore.clone(),
        present: true,
        ..CastMember::default()
    }
}

#[cfg(test)]
mod tests {
    use openrp_core::{Character, Creativity, Direction, Length, Portraits, World};

    use super::*;
    use crate::chat::Reasoning;

    #[test]
    fn play_casts_and_prompts() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        let world =
            World { id: "w".into(), name: "Panem".into(), description: "Twelve districts.".into(), ..World::default() };
        let katniss = Character {
            id: "k".into(),
            name: "Katniss".into(),
            description: "A hunter.".into(),
            ..Character::default()
        };
        let peeta =
            Character { id: "p".into(), name: "Peeta".into(), description: "A baker.".into(), ..Character::default() };
        chat.library_loaded(vec![world], vec![katniss, peeta], Vec::new(), Portraits::at("portraits".into()));
        assert!(!chat.current().playable(), "nothing to write in before Play");

        chat.play("w".into());
        assert!(chat.page == Page::Chat && !chat.current().playable(), "first: who does the user play");
        chat.current().player = Some(openrp_core::Player {
            name: "Gale".into(),
            description: "A hunter too.".into(),
            ..openrp_core::Player::default()
        });
        assert!(chat.current().playable());
        let mut actions = Vec::new();
        chat.menu = Some(Menu::CastLibrary);
        chat.menu_query.insert("kat");
        chat.library_menu_picked(0, &mut actions);
        assert!(chat.menu == Some(Menu::CastLibrary), "stays open to add more");
        assert!(chat.menu_query.text().is_empty(), "with its search cleared for the next");
        chat.library_menu_picked(0, &mut actions);
        assert_eq!(actions.len(), 2, "a begun story is saved with every change");
        assert_eq!(chat.cast_choices().len(), 0, "everyone is cast");
        chat.library_menu_picked(0, &mut actions);
        assert_eq!(chat.current().cast.len(), 2, "no one left to add: nothing happens");
        // The footer creates someone, or leads to the characters page.
        chat.library_footer_picked(0);
        assert!(chat.menu.is_none() && chat.character_form.is_some(), "Create opens the dialog");
        chat.character_form = None;
        chat.library_footer_picked(2);
        assert!(chat.page == Page::Library(Kind::Character));
        chat.page = Page::Chat;
        chat.change_cast(&mut actions, |cast| cast[1].present = false);

        // The cast holds copies: the library losing Katniss changes nothing.
        let world =
            World { id: "w".into(), name: "Panem".into(), description: "Twelve districts.".into(), ..World::default() };
        chat.library_loaded(vec![world], Vec::new(), Vec::new(), Portraits::at("portraits".into()));
        let id = chat.current().id;
        let prompt = chat.instructions(id);
        assert!(
            prompt.contains("# World: Panem\n\nTwelve districts.")
                && prompt.contains("# The user's character: Gale\n\nA hunter too.")
        );
        assert!(
            prompt.contains("## Katniss\n\nA hunter.") && prompt.contains("## Peeta\n\nA baker."),
            "the whole cast, described"
        );
        // Who is where is the story state's.
        let state = chat.state(id).unwrap();
        assert!(state.contains("# In the scene\n\nKatniss") && state.contains("Peeta") && !state.contains("A baker"));

        // Sending saves the story with its world, cast and player.
        actions.clear();
        chat.composer.insert("I step into the arena.");
        chat.send(&mut actions);
        let Some(Action::SaveSession(session)) = actions.first() else { panic!("not saved") };
        assert_eq!(session.world.as_deref(), Some("w"));
        assert_eq!(session.cast.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Katniss", "Peeta"]);
        assert!(session.player.is_some());
        let Some(Action::Send(job)) = actions.last() else { panic!("not sent") };
        assert_eq!(job.instructions, prompt);
        assert!(job.tools, "stories offer the story's tools");
    }

    #[test]
    fn a_starter_begins_unless_the_user_moved_on() {
        use crate::starters::{self, Pick};
        let make = |pick| starters::make(pick, |_| Err("no disk".into())).0;
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        let mut actions = Vec::new();
        chat.starting = Some("Saltmere");
        chat.starter_made(make(Pick::Place(&starters::PLACES[0])), &mut actions);
        assert!(chat.starting.is_none());
        assert_eq!(chat.current().cast.len(), 3);
        let world = chat.current().world.clone().expect("a story in it");
        assert_eq!(chat.library.get(Kind::World, &world).map(|w| w.name.as_str()), Some("Saltmere"));
        // Picked again, or arriving late: in the library, once, and nothing opens.
        chat.starting = Some("Wren Alder");
        let wren = starters::offered().next().expect("someone");
        chat.starter_made(make(Pick::Person(wren)), &mut actions);
        assert_eq!(chat.library.list(Kind::Character).len(), 3);
        assert_eq!(chat.current().world, Some(world), "the story stays open");
    }

    #[test]
    fn a_characters_greeting_opens_the_story() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        let world = World { id: "w".into(), name: "Ard".into(), ..World::default() };
        let greetings = vec!["Hi, {{user}}.".into(), "Back, {{user}}?".into()];
        let mira = Character {
            id: "m".into(),
            name: "Mira".into(),
            greetings,
            examples: "Hm.".into(),
            ..Character::default()
        };
        chat.library_loaded(vec![world], vec![mira], Vec::new(), Portraits::at("portraits".into()));

        // Play on a character: a story in the world picked, with her in the scene.
        chat.play_character = "m".into();
        let mut actions = Vec::new();
        chat.play_character_in("w".into(), &mut actions);
        assert!(
            chat.current().cast.iter().any(|m| m.name == "Mira" && m.examples == "Hm." && m.present),
            "cast with what the prompt needs"
        );
        chat.greet(&mut actions);
        assert!(chat.current().entries.is_empty(), "not before the user says who they are");

        // Once they do, she opens it; her other greeting can be swiped to.
        chat.current().player = Some(openrp_core::Player { name: "Gale".into(), ..openrp_core::Player::default() });
        chat.greet(&mut actions);
        let said = |chat: &mut Chat| {
            let entry = chat.current().entries.first_mut().unwrap();
            entry.refresh_display(false, crate::chat::STORY);
            entry.display.clone()
        };
        assert_eq!(said(&mut chat), "**Mira**: Hi, Gale.");
        assert_eq!(chat.current().greetings(), Some((0, 2)));
        assert!(
            matches!(actions.last(), Some(Action::SaveSession(s)) if s.messages.len() == 1 && s.messages[0].swipes.len() == 1)
        );
        chat.greet(&mut actions);
        assert_eq!(chat.current().entries.len(), 1, "only once");
        chat.swipe_greeting(1, &mut actions);
        assert_eq!((said(&mut chat), chat.current().greetings()), ("**Mira**: Back, Gale?".to_owned(), Some((1, 2))));
        chat.swipe_greeting(0, &mut actions);
        assert_eq!(said(&mut chat), "**Mira**: Hi, Gale.");

        // The model reads her greeting as her turn; once the user writes, it stays.
        chat.composer.insert("Hello.");
        chat.send(&mut actions);
        assert!(chat.current().greetings().is_none());
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        assert!(job.instructions.contains("### How Mira talks"));
        assert!(
            matches!(&job.input()[1], openrp_core::InputItem::ToolCall(call) if call.arguments.contains("Hi, Gale."))
        );
    }

    #[test]
    fn stories_are_exported_once_read() {
        let session = openrp_core::Session {
            id: "s".into(),
            title: "Night".into(),
            world: Some("w".into()),
            messages: vec![openrp_core::StoredMessage::new(openrp_core::Role::User, "Hi.".into())],
            ..openrp_core::Session::default()
        };
        let mut chat = Chat::new(None, Reasoning::Auto, vec![session.summary()]);
        let world = World { id: "w".into(), name: "Ard".into(), ..World::default() };
        chat.library_loaded(vec![world], Vec::new(), Vec::new(), Portraits::at("portraits".into()));
        let id = chat.conversations.iter().find(|c| c.session_id == "s").unwrap().id;
        let mut actions = Vec::new();
        chat.export(id, false, &mut actions);
        assert!(matches!(&actions[..], [Action::LoadSession { .. }]), "read first");
        let mut actions = Vec::new();
        chat.session_loaded(id, Ok(session), &mut actions);
        let [Action::ExportStory { session, world: Some(world), text: false }] = &actions[..] else {
            panic!("exported as a story file, with its world")
        };
        assert_eq!((session.messages.len(), world.name.as_str()), (1, "Ard"));
    }

    #[test]
    fn members_are_stored_in_characters() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.play("w".into());
        let rue = CastMember {
            id: "r".into(),
            name: "Rue".into(),
            description: "Small.".into(),
            portrait: "rue.png".into(),
            present: true,
            ..CastMember::default()
        };
        chat.current().cast.push(rue);
        let labels = |chat: &mut Chat| chat.member_menu(0).into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert_eq!(labels(&mut chat), ["Edit…", "Store in Characters", "Delete"]);
        let mut actions = Vec::new();
        chat.member_menu_picked(0, 1, &mut actions);
        assert!(
            matches!(&actions[..], [Action::SaveCharacter(c)] if c.id == "r" && c.description == "Small." && c.portrait == "rue.png")
        );
        assert_eq!(labels(&mut chat)[1], "Update in Characters", "now cast from the library");

        // Storing again updates that character; the story itself is untouched.
        chat.current().cast[0].description = "Quick.".into();
        chat.member_menu_picked(0, 1, &mut actions);
        let records = chat.library.list(Kind::Character);
        assert!(records.len() == 1 && records[0].description == "Quick.");
        assert!(actions.iter().all(|a| matches!(a, Action::SaveCharacter(_))));

        // Edit opens the member's dialog.
        chat.member_menu_picked(0, 0, &mut actions);
        assert!(chat.character_form().is_some_and(|f| f.subject == super::super::dialog::Subject::Member("r".into())));
    }

    #[test]
    fn chats_are_one_on_one_in_plain_text() {
        let lore = openrp_core::LoreEntry {
            keys: vec!["ale".into()],
            content: "{{char}} brews her own ale.".into(),
            constant: false,
        };
        let mira = Character {
            id: "m".into(),
            name: "Mira".into(),
            description: "{{char}} runs a bar; she likes {{user}}.".into(),
            greetings: vec!["Hi, {{user}}.".into(), "Back?".into()],
            examples: "{{char}}: Hm.".into(),
            lore: vec![lore],
            ..Character::default()
        };
        let portraits = || Portraits::at("portraits".into());
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.library_loaded(Vec::new(), vec![mira.clone()], Vec::new(), portraits());

        // Without a persona, a chat first asks who the user is.
        let mut actions = Vec::new();
        chat.chat_with("m", false, &mut actions);
        assert!(chat.current().is_chat() && chat.current().needs_player() && actions.is_empty());

        // With a starred one, it begins at once, opened by her greeting in plain text.
        let gale = openrp_core::Persona {
            id: "p".into(),
            name: "Gale".into(),
            description: "A hunter.".into(),
            favorite: true,
            ..openrp_core::Persona::default()
        };
        chat.library_loaded(Vec::new(), vec![mira], vec![gale], portraits());
        chat.chat_with("m", true, &mut actions);
        let first = chat.current().id;
        assert_eq!(chat.current().player.as_ref().map(|p| p.name.as_str()), Some("Gale"));
        assert_eq!(chat.current().greetings(), Some((0, 2)));
        let entry = &mut chat.current().entries[0];
        assert!(entry.message.tool_calls.is_empty() && entry.message.content == "Hi, Gale.");
        entry.refresh_display(false, (true, Some("Mira"), &|_| false));
        assert_eq!(entry.display, "**Mira**: Hi, Gale.", "her bubble");
        assert!(matches!(actions.last(), Some(Action::SaveSession(s)) if s.mode == Mode::Chat && s.cast.len() == 1));

        // Her prompt is plain: no tools, and the notes end with what to do now.
        chat.composer.insert("Two ales.");
        chat.send(&mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        assert!(!job.tools && job.tool_choice.is_none());
        let prompt = &job.instructions;
        assert!(prompt.starts_with("You are Mira.") && !prompt.contains("tool"), "{prompt}");
        assert!(prompt.contains("# Mira\n\nMira runs a bar; she likes Gale.") && prompt.contains("Mira: Hm."));
        assert!(prompt.contains("# Gale\n\nA hunter."));
        let state = job.state.clone().unwrap();
        assert!(state.contains("Mira brews her own ale.") && state.ends_with("Now write Mira's reply, as Mira only."));
        assert!(
            matches!(&job.input()[..2], [openrp_core::InputItem::Message { .. }, openrp_core::InputItem::Message { text, .. }] if text == "Hi, Gale.")
        );

        // The reply streams in as text; what small models add around it goes.
        let text = "Mira: *pours two* On the house.\n\nGale: Thanks!".to_owned();
        chat.stream_event(job.conversation, job.stream, openrp_core::StreamEvent::Text(text));
        let done =
            openrp_core::Completion { usage: openrp_core::Usage::new(5, 5), tool_calls: Vec::new(), incomplete: None };
        chat.stream_event(job.conversation, job.stream, openrp_core::StreamEvent::Completed(done.clone()));
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut actions);
        let reply = &chat.current().entries.last().unwrap().message;
        assert_eq!((reply.content.as_str(), reply.failed), ("*pours two* On the house.", false));

        // An edit is her new text.
        chat.edit_turn(1);
        let edit = chat.turn_edit().expect("editing");
        assert_eq!(edit.slots[0].character.as_deref(), Some("Mira"));
        edit.fields.insert(" Drink up.");
        chat.save_turn_edit(&mut actions);
        let reply = &chat.current().entries.last().unwrap().message;
        assert!(reply.content.ends_with("Drink up.") && reply.tool_calls.is_empty());

        // Continue: she carries on her last reply, which the new words join.
        let length = |chat: &mut Chat| chat.current().entries.len();
        let before = length(&mut chat);
        chat.extend(&mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        assert!(job.state.as_deref().is_some_and(|s| s.ends_with("Continue Mira's last reply from exactly where it stops, as Mira only. Do not repeat anything already written.")));
        let text = |t: &str| openrp_core::StreamEvent::Text(t.to_owned());
        chat.stream_event(job.conversation, job.stream, text("  "));
        chat.stream_event(job.conversation, job.stream, text(" *She winks.*"));
        chat.stream_event(job.conversation, job.stream, openrp_core::StreamEvent::Completed(done.clone()));
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut actions);
        let reply = &chat.current().entries.last().unwrap().message;
        assert_eq!(reply.content, "*pours two* On the house. Drink up.\n\n*She winks.*");
        assert_eq!((reply.usage.output_tokens, length(&mut chat)), (10, before), "one reply, billed for both");

        // A failed Continue leaves the reply as it was.
        chat.extend(&mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        chat.stream_event(job.conversation, job.stream, text("Half"));
        let bad = openrp_core::Error::Response { code: Some("invalid_request_error".into()), message: "no".into() };
        chat.stream_end(job.conversation, job.stream, Err(bad), &mut actions);
        let entries = &chat.current().entries;
        assert!(entries[before - 1].message.content.ends_with("*She winks.*") && entries[before].message.failed);
        chat.current().entries.pop();
        // So does one whose connection closed, over a reply never cleaned (a
        // card's greeting): it is not cut where the cleaning would move it.
        chat.current().entries.last_mut().unwrap().message.content = "Mira: Hi é".into();
        chat.extend(&mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        chat.stream_event(job.conversation, job.stream, text("aaaaé"));
        chat.stream_end(job.conversation, job.stream, Ok(false), &mut actions);
        assert_eq!(chat.current().entries.last().unwrap().message.content, "Mira: Hi é");
        chat.current().retry = None;
        // What it adds counts even when the cleaning takes more away.
        chat.extend(&mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        chat.stream_event(job.conversation, job.stream, text("ok"));
        chat.stream_event(job.conversation, job.stream, openrp_core::StreamEvent::Completed(done.clone()));
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut actions);
        let reply = &chat.current().entries.last().unwrap().message;
        assert_eq!((reply.content.as_str(), reply.failed), ("Hi é ok", false));
        chat.current().entries.last_mut().unwrap().message.content = "Hi.".into();

        // The arrows swipe; past the last reply, a new one.
        chat.swipe_key(true, &mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("regenerated") };
        chat.stream_event(job.conversation, job.stream, text("Hello again."));
        chat.stream_event(job.conversation, job.stream, openrp_core::StreamEvent::Completed(done.clone()));
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut actions);
        assert_eq!(chat.current().swipes().map(|(_, shown, count)| (shown, count)), Some((1, 2)));
        chat.swipe_key(false, &mut actions);
        assert_eq!(chat.current().swipes().map(|(_, shown, _)| shown), Some(0));
        assert_eq!(chat.current().entries.last().unwrap().message.content, "Hi.");

        // Her character opens this chat again; a fresh one starts another.
        chat.go_home();
        chat.chat_with("m", false, &mut actions);
        assert_eq!(chat.current().id, first, "the latest chat with her");
        let direction = Direction { creativity: Creativity::Wild, length: Length::Short, ..Direction::default() };
        (chat.current().note, chat.current().direction) = ("Be brief.".into(), direction);
        chat.chat_with("m", true, &mut actions);
        assert_ne!(chat.current().id, first);
        assert!(chat.current().note == "Be brief." && chat.current().direction == direction, "it goes on as directed");
    }

    #[test]
    fn the_cast_panel_docks_where_there_is_room() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        let wide = Rect::new(256.0, 0.0, 1200.0, 800.0);
        let narrow = Rect::new(256.0, 0.0, 700.0, 800.0);
        assert!(chat.cast_panel(wide).is_none(), "no story, no panel");
        chat.play("w".into());
        let (rect, docked) = chat.cast_panel(wide).unwrap();
        assert!(docked && (rect.right() - wide.right()).abs() < 0.5 && (rect.y - wide.y).abs() < 0.5);
        assert!(chat.cast_panel(narrow).is_none(), "too narrow to dock: hidden until asked for");
        chat.toggle_cast(narrow);
        let (rect, docked) = chat.cast_panel(narrow).unwrap();
        assert!(!docked, "then it floats");
        assert!(
            rect.right() < narrow.right() && rect.y >= narrow.y + theme::HEADER_HEIGHT,
            "over the canvas, below its header"
        );
        chat.toggle_cast(wide);
        assert!(chat.cast_panel(wide).is_none(), "hidden by the user, it stays hidden");
    }

    #[test]
    fn deleting_a_world_deletes_its_stories() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        for world in ["a", "b"] {
            chat.play(world.into());
            chat.current().player = Some(openrp_core::Player { name: "Gale".into(), ..openrp_core::Player::default() });
            chat.composer.insert("Hello.");
            chat.send(&mut Vec::new());
        }
        // A world's page lists its stories.
        let world = |id: &str| openrp_core::World { id: id.into(), name: id.into(), ..openrp_core::World::default() };
        chat.library_loaded(vec![world("a"), world("b")], Vec::new(), Vec::new(), Portraits::at("portraits".into()));
        assert!(chat.world_stories().is_empty(), "no world open");
        chat.library.open_form(Kind::World, "a");
        let stories = chat.world_stories();
        assert!(
            stories.len() == 1
                && chat.conversations.iter().any(|c| c.id == stories[0].id && c.world.as_deref() == Some("a"))
        );

        let mut actions = Vec::new();
        chat.delete_world_stories("a", &mut actions);
        assert_eq!(actions.iter().filter(|a| matches!(a, Action::DeleteSessions(_))).count(), 1);
        assert!(chat.conversations.iter().all(|c| c.world.as_deref() != Some("a")));
        assert!(chat.conversations.iter().any(|c| c.world.as_deref() == Some("b")));
    }
}
