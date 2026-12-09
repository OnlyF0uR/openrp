//! The character dialog. It asks who the user plays (a new story asks
//! before it begins; the "You" chip edits them later): typed, or one of
//! their personas picked with a click (a starred one is filled in at
//! once), and what was typed can be saved as a persona. It also edits the
//! story's cast: changing a member, creating one, or having the AI
//! generate one, which then opens as a new member to review before it
//! joins. It also sets the scene by hand (click it in the cast strip).
//! Everything it changes belongs to the story only.

use arboard::Clipboard;
use openrp_core::{CastMember, Creativity, Direction, Error, Length, Player, ToolCall, new_id, rename};
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::CursorIcon;

use super::{Chat, Load, Menu, Reasoning, model_name, names, tools, usable};
use crate::app::Action;
use crate::color::{ColorPicker, Pick, color_button};
use crate::editor::Editor;
use crate::form::{FIELD_PAD, Fields};
use crate::library::{Kind, Record, name_editor, portrait, text_editor};
use crate::paint::{Painter, Rect, fade, mix};
use crate::text::Style;
use crate::theme;
use crate::ui::{ButtonStyle, Ui, button, icon, id, segmented};

/// The form's fields. Generating uses only the first, for the idea.
const NAME: usize = 0;
const DESCRIPTION: usize = 1;
/// Widest the form gets.
const WIDTH: f32 = 560.0;
/// Smallest height of the description field.
const DESCRIPTION_MIN_H: f32 = 140.0;
/// Smallest height of the idea field.
const IDEA_MIN_H: f32 = 96.0;
/// Side of a cast member's portrait, beside the name field.
const PHOTO: f32 = 58.0;
/// Widest the memories dialog gets.
const MEMORY_WIDTH: f32 = 640.0;
/// Space between two memories.
const MEMORY_GAP: f32 = 8.0;
/// Height of a dialog's foot: the space above its buttons, the buttons and
/// the space below them.
const FOOTER_H: f32 = 24.0 + 34.0 + 24.0;
/// Size of the button removing a memory.
const REMOVE: f32 = 28.0;
/// Height of a persona's card in the player form.
const PERSONA_H: f32 = 56.0;
/// Most personas shown as cards; the rest are a search away.
const PERSONA_CARDS: usize = 4;

/// Whether who the user plays is kept as a persona.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// Not yet: it can be saved.
    No,
    /// A persona has the name, but not this description or portrait.
    Changed,
    /// Exactly as typed.
    Yes,
}

/// Height of the model, creativity and length choices in the direction form.
const DIRECTION_H: f32 = 8.0 + 3.0 * DIRECTION_ROW;
/// Height of one of those choices: its label, the control and the space after.
const DIRECTION_ROW: f32 = 22.0 + 32.0 + 20.0;

/// The direction form's two choices at `(x, y)`, `width` wide: how boldly
/// and at what length the story is told, each with a line on what the
/// chosen one means. Returns a newly chosen direction.
fn direction_choices(
    p: &mut Painter,
    ui: &mut Ui,
    (x, y, width): (f32, f32, f32),
    now: Direction,
) -> Option<Direction> {
    let t = p.theme;
    let mut chosen = None;
    let mut row = |p: &mut Painter, top: f32, (label, labels, at, about): (&str, &[&str], usize, &str)| {
        p.label(label, theme::LABEL, x, top, t.text);
        let about = p.layout(about, theme::SMALL, None);
        p.text(&about, x + width - about.width(), top, t.text_faint);
        segmented(p, ui, Rect::new(x, top + 22.0, width, 32.0), labels, at)
    };
    let creativity = [Creativity::Grounded, Creativity::Balanced, Creativity::Vivid, Creativity::Wild];
    let at = creativity.iter().position(|c| *c == now.creativity).unwrap_or(1);
    let about = [
        "Plausible and restrained",
        "As the model writes",
        "Vivid detail, surprising turns",
        "Bold, impulsive, unpredictable",
    ];
    let labels = ["Grounded", "Balanced", "Vivid", "Wild"];
    if let Some(i) = row(p, y, ("Creativity", &labels, at, about[at])) {
        chosen = Some(Direction { creativity: creativity[i], ..now });
    }
    let length = [Length::Short, Length::Medium, Length::Long];
    let at = length.iter().position(|l| *l == now.length).unwrap_or(1);
    let about = ["A line or two", "As the moment needs", "A full beat of the scene"];
    if let Some(i) = row(p, y + DIRECTION_ROW, ("Length", &["Short", "Medium", "Long"], at, about[at])) {
        chosen = Some(Direction { length: length[i], ..chosen.unwrap_or(now) });
    }
    chosen
}

/// The direction form's model and thinking buttons at `(x, y)`, `width`
/// wide, under their labels. Returns the menu one of them opens, and where.
fn model_choices(
    p: &mut Painter,
    ui: &mut Ui,
    (x, y, width): (f32, f32, f32),
    (model, effort): (&str, &str),
    open: Option<Menu>,
) -> Option<(Menu, Rect)> {
    let t = p.theme;
    let effort_w = 168.0;
    let model_rect = Rect::new(x, y + 22.0, width - effort_w - 8.0, 32.0);
    let effort_rect = Rect::new(model_rect.right() + 8.0, y + 22.0, effort_w, 32.0);
    p.label("Model", theme::LABEL, x, y, t.text);
    p.label("Thinking", theme::LABEL, effort_rect.x, y, t.text);
    let mut opened = None;
    if dropdown(p, ui, model_rect, (None, model), open == Some(Menu::Model)) {
        opened = Some((Menu::Model, model_rect));
    }
    if dropdown(p, ui, effort_rect, (Some(icon::BRAIN), effort), open == Some(Menu::Reasoning)) {
        opened = Some((Menu::Reasoning, effort_rect));
    }
    opened
}

/// A field-like button showing `label` (after `glyph`, if any) and a
/// chevron, that opens a menu (`open` while it shows). Returns whether it
/// was clicked.
fn dropdown(p: &mut Painter, ui: &mut Ui, rect: Rect, (glyph, label): (Option<char>, &str), open: bool) -> bool {
    let t = p.theme;
    let hovered = ui.hovered(rect);
    let hover = ui.anim(id(("dropdown", rect.x.to_bits(), rect.y.to_bits())), f32::from(u8::from(hovered || open)));
    p.bordered(rect, mix(t.surface, t.hover, hover), theme::RADIUS_SM, 1.0, t.border_strong);
    let mid = rect.y + rect.h * 0.5;
    let lead = match glyph {
        Some(glyph) => {
            icon::draw(p, glyph, (rect.x + 19.0, mid), 15.0, t.text_muted);
            34.0
        }
        None => 12.0,
    };
    let mut text = p.layout(label, theme::LABEL, None);
    text.truncate(p.fonts, rect.w - lead - 34.0);
    p.text(&text, rect.x + lead, mid - text.height() * 0.5, t.text);
    icon::draw(p, icon::CHEVRON_DOWN, (rect.right() - 17.0, mid), 14.0, t.text_muted);
    if hovered {
        ui.cursor = CursorIcon::Pointer;
    }
    hovered && ui.clicked(rect)
}

/// Who the form describes.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Subject {
    /// The user's character.
    Player,
    /// The cast member with this id.
    Member(String),
    /// Someone new for the cast.
    NewMember,
    /// An idea for the AI to make someone new from.
    Generate {
        /// The request on its way, if one is.
        request: Option<u64>,
        /// Why the last one failed.
        error: Option<String>,
    },
    /// Where the story is now and what it is like there.
    Scene,
    /// How the user directs the story: creativity and length as chosen so
    /// far, and their note (the form's one field).
    Direction(Direction),
    /// The story's memories, one per line.
    Memory,
}

/// Memories from this many on get a search field.
const SEARCH_FROM: usize = 4;

/// Where `query` occurs in `text`, ignoring case: byte ranges of `text`,
/// in order, not overlapping. Empty for an empty query.
fn occurrences(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let mut found = Vec::new();
    if query.is_empty() {
        return found;
    }
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let mut from = 0;
    for (start, _) in text.char_indices() {
        if start < from {
            continue;
        }
        let mut end = start;
        let mut rest = text[start..].chars();
        let whole = query.chars().all(|q| {
            rest.next().is_some_and(|c| {
                end += c.len_utf8();
                same(c, q)
            })
        });
        if whole {
            found.push(start..end);
            from = end;
        }
    }
    found
}

/// The memories typed in `fields`, one per field: on one line, list marks
/// dropped, empty ones left out.
fn memories(fields: &Fields) -> Vec<String> {
    (0..fields.count())
        .map(|k| {
            fields.text(k).trim().trim_start_matches(['-', '•', '*']).split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .filter(|m| !m.is_empty())
        .collect()
}

impl Subject {
    /// Shows one free-text field (the first) rather than name and description.
    fn single(&self) -> bool {
        matches!(self, Self::Generate { .. } | Self::Scene | Self::Direction(_))
    }
}

/// The character form of one conversation.
pub(super) struct CharacterForm {
    /// The conversation it edits.
    pub conversation: u64,
    /// Name and description (or the idea or scene alone).
    pub fields: Fields,
    /// Who it describes.
    pub subject: Subject,
    /// A dialog that can be cancelled, not the first question of a story.
    editing: bool,
    /// How far the memory list, or a form taller than the window, is
    /// scrolled.
    scroll: f32,
    /// Where the caret was last frame, within the scrolled content: when
    /// it moves, the form scrolls to keep it in sight.
    caret_at: Option<(f32, f32)>,
    /// A cast member's portrait file name; empty for none.
    portrait: String,
    /// Their colour, as `#rrggbb`; empty for one from their name.
    color: String,
    /// The colour picker, while it is open.
    picker: Option<ColorPicker>,
    /// The image picker is open for the portrait.
    pub picking: bool,
    /// Why the last portrait could not be used.
    pick_error: Option<String>,
    /// The direction form's model and effort, as picked so far.
    story_model: Option<(String, Reasoning)>,
    /// The memories dialog's search: which memories are listed. It has
    /// the keys unless it is idle.
    search: Fields,
}

impl CharacterForm {
    /// Applies what the colour picker asked for.
    pub(super) fn picked(&mut self, pick: Pick) {
        match pick {
            Pick::Set(color) => self.color = color,
            Pick::Close => self.picker = None,
            Pick::Stay => {}
        }
    }

    /// Text committed by an input method: into the colour picker while it
    /// is open, else the focused field.
    pub(super) fn insert(&mut self, text: &str) {
        if let Some(picker) = &mut self.picker {
            let pick = picker.insert(text);
            self.picked(pick);
        } else if !self.search.idle() {
            self.search.insert(text);
            self.scroll = 0.0;
        } else {
            self.fields.insert(text);
        }
    }

    fn new(conversation: u64, fields: Fields, subject: Subject, editing: bool) -> Self {
        Self {
            conversation,
            fields,
            subject,
            editing,
            scroll: 0.0,
            caret_at: None,
            portrait: String::new(),
            color: String::new(),
            picker: None,
            picking: false,
            pick_error: None,
            story_model: None,
            search: {
                let mut search = Fields::new([Editor::restricted(120, |c| !c.is_control())], [false]);
                search.set_idle(true);
                search
            },
        }
    }

    /// The memories the search lists: every one, or those mentioning it.
    fn listed(&self) -> Vec<usize> {
        let query = self.search.text(0).trim();
        (0..self.fields.count())
            .filter(|&k| query.is_empty() || !occurrences(self.fields.text(k), query).is_empty())
            .collect()
    }

    /// Gives the keys to the search (`true`) or the memories.
    fn searching(&mut self, search: bool) {
        self.search.set_idle(!search);
        self.fields.set_idle(search);
    }

    /// The caret of the field that has the keys.
    pub(super) fn caret(&self) -> Option<Rect> {
        if self.search.idle() { self.fields.caret() } else { self.search.caret() }
    }

    /// The image picker closed: `Ok(Some(name))` is a portrait copied in.
    pub(super) fn portrait_picked(&mut self, result: Result<Option<String>, String>) {
        self.picking = false;
        match result {
            Ok(Some(name)) => (self.portrait, self.pick_error) = (name, None),
            Ok(None) => {}
            Err(e) => self.pick_error = Some(e),
        }
    }
}

/// The generator's answer as the name and description it made, or why
/// there are none.
fn made(result: Result<Option<ToolCall>, Error>) -> Result<(String, String), String> {
    result.map_err(|e| e.to_string()).and_then(|call| {
        call.as_ref()
            .and_then(tools::generated)
            .ok_or_else(|| "The model did not describe anyone. Try again.".to_owned())
    })
}

/// Everything a worker thread needs to generate one character.
pub struct GenerateJob {
    /// Conversation it is for; `None` for the Characters page.
    pub conversation: Option<u64>,
    /// Identifies the request, so a stale result is dropped.
    pub request: u64,
    /// Model identifier.
    pub model: String,
    /// Reasoning effort, or `None` for the model default.
    pub reasoning: Option<&'static str>,
    /// The generator's system prompt.
    pub instructions: String,
    /// What the user asked for.
    pub idea: String,
}

impl Chat {
    /// The open conversation's character form, if it is shown.
    pub(super) fn character_form(&mut self) -> Option<&mut CharacterForm> {
        let current = self.current;
        self.character_form.as_mut().filter(|f| f.conversation == current)
    }

    /// Opens the player form for a new story that needs one, and drops a
    /// stale one: from another conversation, or for a player now known.
    pub(super) fn sync_character_form(&mut self) {
        let current = self.current;
        let needs = self.current().needs_player();
        match &self.character_form {
            Some(form) if form.conversation == current && (form.editing || needs) => {}
            _ if needs => {
                // The starred persona fills in by itself.
                let persona = self.library.default_persona().cloned().unwrap_or_default();
                let fields =
                    Fields::new([name_editor(&persona.name), text_editor(&persona.description)], [false, true]);
                let mut form = CharacterForm::new(current, fields, Subject::Player, false);
                (form.portrait, form.color) = (persona.portrait, persona.color);
                self.character_form = Some(form);
            }
            _ => self.character_form = None,
        }
    }

    /// The user's personas, starred first, then the most recently edited.
    pub(super) fn persona_choices(&self) -> Vec<&Record> {
        let mut personas: Vec<&Record> = self.library.list(Kind::Persona).iter().collect();
        personas.sort_by_key(|r| !r.favorite);
        personas
    }

    /// The id of the persona the player form is filled in with, if it is
    /// exactly one of them.
    pub(super) fn player_choice(&mut self) -> Option<String> {
        let form = self.character_form().filter(|f| f.subject == Subject::Player)?;
        let (name, description) =
            (form.fields.text(NAME).trim().to_owned(), form.fields.text(DESCRIPTION).trim().to_owned());
        let (photo, color) = (form.portrait.clone(), form.color.clone());
        self.persona_choices()
            .into_iter()
            .find(|r| {
                names::same(&r.name, &name) && r.description == description && r.portrait == photo && r.color == color
            })
            .map(|r| r.id.clone())
    }

    /// Fills the player form with persona `index` of [`Chat::persona_choices`].
    pub(super) fn play_as(&mut self, index: usize) {
        let Some(persona) = self.persona_choices().get(index).map(|r| (*r).clone()) else { return };
        if let Some(form) = self.character_form().filter(|f| f.subject == Subject::Player) {
            form.fields.replace(NAME, &persona.name);
            form.fields.replace(DESCRIPTION, &persona.description);
            (form.portrait, form.color, form.picker) = (persona.portrait, persona.color, None);
        }
    }

    /// Opens the form as a dialog over the story.
    fn open_form(&mut self, subject: Subject, name: &str, description: &str) {
        let fields = if subject.single() {
            Fields::new([text_editor(name), text_editor("")], [true, true])
        } else {
            Fields::new([name_editor(name), text_editor(description)], [false, true])
        };
        self.menu = None;
        self.character_form = Some(CharacterForm::new(self.current, fields, subject, true));
    }

    /// Opens the form to change who the user plays.
    pub(super) fn edit_player(&mut self) {
        let player = self.current().player.clone().unwrap_or_default();
        self.open_form(Subject::Player, &player.name, &player.description);
        if let Some(form) = &mut self.character_form {
            (form.portrait, form.color) = (player.portrait, player.color);
        }
    }

    /// Opens the form to change cast member `index`.
    pub(super) fn edit_member(&mut self, index: usize) {
        if let Some(member) = self.current().cast.get(index).cloned() {
            self.open_form(Subject::Member(member.id), &member.name, &member.description);
            if let Some(form) = &mut self.character_form {
                (form.portrait, form.color) = (member.portrait, member.color);
            }
        }
    }

    /// Opens the form for someone new in the cast.
    pub(super) fn create_member(&mut self) {
        self.open_form(Subject::NewMember, "", "");
    }

    /// Opens the form asking the AI for someone new in the cast.
    pub(super) fn generate_member(&mut self) {
        self.open_form(Subject::Generate { request: None, error: None }, "", "");
    }

    /// Opens the form to set the scene by hand.
    pub(super) fn edit_scene(&mut self) {
        let scene = self.current().scene.clone();
        self.open_form(Subject::Scene, &scene, "");
    }

    /// Opens the form directing the story: creativity, length and a note.
    pub(super) fn edit_direction(&mut self) {
        let (note, direction) = (self.current().note.clone(), self.current().direction);
        let (model, reasoning) = self.story_model(self.current);
        let picked = (model.to_owned(), reasoning);
        self.open_form(Subject::Direction(direction), &note, "");
        if let Some(form) = &mut self.character_form {
            form.story_model = Some(picked);
        }
    }

    /// The model and effort the open direction form has picked.
    pub(super) fn direction_model(&self) -> Option<(&str, Reasoning)> {
        let form = self.character_form.as_ref().filter(|f| f.conversation == self.current)?;
        form.story_model.as_ref().map(|(model, reasoning)| (model.as_str(), *reasoning))
    }

    /// The open direction form's model and effort, to pick another.
    pub(super) fn direction_pick(&mut self) -> Option<&mut (String, Reasoning)> {
        self.character_form()?.story_model.as_mut()
    }

    /// Opens the story's memories: a field each, to change, remove or add to.
    pub(super) fn edit_memories(&mut self) {
        let mut memories = self.current().memories.clone();
        if memories.is_empty() {
            memories.push(String::new());
        }
        self.menu = None;
        let long = memories.len() >= SEARCH_FROM;
        let fields = Fields::multiline(&memories);
        let mut form = CharacterForm::new(self.current, fields, Subject::Memory, true);
        // A long list opens on its search: finding one is what it is opened for.
        form.searching(long);
        self.character_form = Some(form);
    }

    /// Whether someone in the story other than `subject` is called `name`:
    /// the tools tell characters apart by name.
    fn name_taken(&mut self, subject: &Subject, name: &str) -> bool {
        let conversation = self.current();
        let player =
            *subject != Subject::Player && conversation.player.as_ref().is_some_and(|p| names::same(&p.name, name));
        player
            || conversation
                .cast
                .iter()
                .any(|m| names::same(&m.name, name) && !matches!(subject, Subject::Member(id) if *id == m.id))
    }

    /// Applies the form, if it has a free name, and closes it; when
    /// generating, sends the request instead.
    pub(super) fn submit_form(&mut self, actions: &mut Vec<Action>) {
        let Some(form) = self.character_form() else {
            return;
        };
        let subject = form.subject.clone();
        if subject == Subject::Memory {
            let typed = memories(&form.fields);
            self.character_form = None;
            let conversation = self.current();
            conversation.memories = typed;
            if !conversation.is_fresh() && conversation.load == Load::Loaded {
                actions.push(Action::SaveSession(conversation.to_session()));
            }
            return;
        }
        let name = form.fields.text(NAME).trim().to_owned();
        let description = form.fields.text(DESCRIPTION).trim().to_owned();
        let (portrait, color) = (form.portrait.clone(), form.color.clone());
        let story_model = form.story_model.clone();
        if let Subject::Generate { request, .. } = subject {
            if request.is_none() {
                self.generate(name, actions);
            }
            return;
        }
        // The scene may be emptied: the model then sets it afresh.
        if !matches!(subject, Subject::Scene | Subject::Direction(_))
            && (name.is_empty() || self.name_taken(&subject, &name))
        {
            return;
        }
        self.character_form = None;
        if let (Subject::Direction(_), Some((model, reasoning))) = (&subject, story_model) {
            self.set_story_model(model, reasoning, actions);
        }
        let conversation = self.current();
        // Begin: the story opens with a greeting, if someone in it has one.
        let begins = subject == Subject::Player && conversation.player.is_none();
        // A new name keeps the old one as an alias: earlier turns use it.
        // Without turns an alias only tells the model a name nothing uses.
        let untold = conversation.entries.is_empty();
        match subject {
            Subject::Player => match &mut conversation.player {
                Some(player) => {
                    rename(&mut player.name, &mut player.aliases, &name);
                    if untold {
                        player.aliases.clear();
                    }
                    (player.description, player.portrait, player.color) = (description, portrait, color);
                }
                None => conversation.player = Some(Player { name, description, portrait, color, ..Player::default() }),
            },
            Subject::Member(id) => {
                if let Some(member) = conversation.cast.iter_mut().find(|m| m.id == id) {
                    rename(&mut member.name, &mut member.aliases, &name);
                    if untold {
                        member.aliases.clear();
                    }
                    (member.description, member.portrait, member.color) = (description, portrait, color);
                }
            }
            Subject::NewMember => {
                conversation.cast.push(CastMember {
                    id: new_id(),
                    name,
                    description,
                    portrait,
                    color,
                    present: true,
                    ..CastMember::default()
                });
            }
            Subject::Scene => conversation.scene = name,
            Subject::Direction(direction) => (conversation.note, conversation.direction) = (name, direction),
            Subject::Memory | Subject::Generate { .. } => {}
        }
        if !conversation.is_fresh() && conversation.load == Load::Loaded {
            actions.push(Action::SaveSession(conversation.to_session()));
        }
        if begins {
            self.greet(actions);
        }
    }

    /// Asks the generator for someone matching `idea`.
    fn generate(&mut self, idea: String, actions: &mut Vec<Action>) {
        let conversation =
            self.conversations.iter().find(|c| c.id == self.current).expect("the current conversation always exists");
        let world = conversation
            .world
            .as_deref()
            .and_then(|w| self.library.get(Kind::World, w))
            .map(|w| (w.name.as_str(), w.description.as_str()));
        let cast: Vec<&str> = conversation.cast.iter().map(|m| m.name.as_str()).collect();
        let instructions = tools::generator_prompt(world, conversation.player.as_ref().map(|p| p.name.as_str()), &cast);
        let idea = if idea.is_empty() { tools::SURPRISE.to_owned() } else { idea };
        let request = self.generate_job(Some(self.current), instructions, idea, actions);
        if let Some(form) = self.character_form() {
            form.subject = Subject::Generate { request: Some(request), error: None };
        }
    }

    /// Asks the generator for a library character matching `idea`, for the
    /// Characters page's form.
    pub(super) fn generate_for_library(&mut self, idea: String, actions: &mut Vec<Action>) {
        let idea = if idea.is_empty() { tools::SURPRISE_LIBRARY.to_owned() } else { idea };
        let request = self.generate_job(None, tools::generator_prompt(None, None, &[]), idea, actions);
        self.library.generating(request);
    }

    /// Pushes a generator request for `conversation` (`None`: the library)
    /// and returns its id.
    fn generate_job(
        &mut self,
        conversation: Option<u64>,
        instructions: String,
        idea: String,
        actions: &mut Vec<Action>,
    ) -> u64 {
        let request = self.next_id();
        let (model, reasoning) = self.side_model(self.current);
        actions.push(Action::GenerateCharacter(GenerateJob {
            conversation,
            request,
            model,
            reasoning,
            instructions,
            idea,
        }));
        request
    }

    /// The generator answered `request` with its call: the form becomes
    /// the new member to review, or shows why it failed. Results for a
    /// form that was closed or changed since are dropped. `conversation`
    /// is `None` for the Characters page's form.
    pub fn character_generated(
        &mut self,
        conversation: Option<u64>,
        request: u64,
        result: Result<Option<ToolCall>, Error>,
    ) {
        let Some(conversation) = conversation else {
            self.library.generated(request, made(result));
            return;
        };
        let Some(form) = self.character_form.as_mut().filter(|f| f.conversation == conversation) else {
            return;
        };
        if !matches!(form.subject, Subject::Generate { request: Some(r), .. } if r == request) {
            return;
        }
        match made(result) {
            Ok((name, description)) => {
                form.fields = Fields::new([name_editor(&name), text_editor(&description)], [false, true]);
                form.subject = Subject::NewMember;
            }
            Err(error) => form.subject = Subject::Generate { request: None, error: Some(error) },
        }
    }

    /// Keyboard input for the character form. Returns `false` when it is
    /// not open, so the composer gets the key.
    pub(super) fn dialog_key(
        &mut self,
        event: &KeyEvent,
        mods: ModifiersState,
        cb: &mut Option<Clipboard>,
        actions: &mut Vec<Action>,
    ) -> bool {
        let primary = if cfg!(target_os = "macos") { mods.super_key() } else { mods.control_key() };
        let Some(form) = self.character_form() else {
            return false;
        };
        let submits = primary
            && match &event.logical_key {
                Key::Named(NamedKey::Enter) => true,
                Key::Character(c) => c.eq_ignore_ascii_case("s"),
                _ => false,
            };
        // An open colour picker takes the keys, but saving still saves.
        if let Some(picker) = form.picker.as_mut().filter(|_| !submits) {
            let pick = picker.key(event, mods, cb);
            form.picked(pick);
            return true;
        }
        let single = form.subject.single();
        if form.subject == Subject::Memory && !submits {
            let find = primary && matches!(&event.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("f"));
            let query = !form.search.text(0).is_empty();
            match &event.logical_key {
                // Cmd/Ctrl+F searches, Esc clears the search before it closes.
                _ if find => {
                    form.searching(true);
                    return true;
                }
                Key::Named(NamedKey::Escape) if query => {
                    form.search.replace(0, "");
                    form.searching(true);
                    return true;
                }
                // Enter or Down goes to the first memory found.
                Key::Named(NamedKey::Enter | NamedKey::ArrowDown) if !form.search.idle() => {
                    if let Some(&first) = form.listed().first() {
                        form.searching(false);
                        form.fields.focus(first);
                    }
                    return true;
                }
                Key::Named(NamedKey::Escape) => {}
                _ if !form.search.idle() => {
                    form.search.key(event, mods, cb);
                    form.scroll = 0.0;
                    return true;
                }
                // A memory added while searching would hide: the search goes.
                Key::Named(NamedKey::Enter) if query => form.search.replace(0, ""),
                _ => {}
            }
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) if form.editing => self.character_form = None,
            Key::Named(NamedKey::Enter) if primary => self.submit_form(actions),
            Key::Character(c) if primary && c.eq_ignore_ascii_case("s") => self.submit_form(actions),
            // The first field is the only one shown.
            Key::Named(NamedKey::Tab) if single => {}
            // A memory is one line: Enter starts the next.
            Key::Named(NamedKey::Enter) if form.subject == Subject::Memory => {
                form.fields.push("");
                form.scroll = f32::MAX;
            }
            _ => {
                form.fields.key(event, mods, cb);
            }
        }
        true
    }

    /// Draws the character form: in `area` for a new story, or as a dialog
    /// over it otherwise.
    pub(super) fn draw_character_form(&mut self, p: &mut Painter, ui: &mut Ui, area: Rect, actions: &mut Vec<Action>) {
        let t = p.theme;
        let world =
            self.current().world.clone().and_then(|id| self.library.get(Kind::World, &id).map(|w| w.name.clone()));
        let partner = self.current().chat_partner().map(|m| m.name.clone());
        // Who the user is in a chat, which its direction form leads to.
        let you = partner.as_ref().map(|_| self.current().player.as_ref().map_or_else(String::new, |p| p.name.clone()));
        // The story's model and effort, as the direction form has them.
        let story_model = self.direction_model().map(|(model, reasoning)| {
            (model_name(&self.models, model).to_owned(), usable(&self.models, model, reasoning).label())
        });
        let open_menu = self.menu;
        let Some(form) = self.character_form() else {
            return;
        };
        if form.subject == Subject::Memory {
            self.draw_memories(p, ui, area, actions);
            return;
        }
        // An open colour picker covers what is beneath it.
        let covered = ui.blocker;
        let shield = form.picker.as_ref().and_then(|picker| picker.rect).or(covered);
        ui.blocker = shield;
        let (subject, editing) = (form.subject.clone(), form.editing);
        let name = form.fields.text(NAME).trim().to_owned();
        let description = form.fields.text(DESCRIPTION).trim().to_owned();
        let generate = match &subject {
            Subject::Generate { request, error } => Some((request.is_some(), error.clone())),
            _ => None,
        };
        let (photo, pick_error, color) = (form.portrait.clone(), form.pick_error.clone(), form.color.clone());
        let single = subject.single();
        let taken = !single && !name.is_empty() && self.name_taken(&subject, &name);
        // Cast members and the user's character get a portrait beside their name.
        let photo_path = matches!(subject, Subject::Member(_) | Subject::NewMember | Subject::Player)
            .then(|| self.library.portrait_path(&photo));
        // Who the user plays: one of their personas, starred first, and
        // whether what is typed is kept as one.
        let (personas, more, kept) = if subject == Subject::Player {
            let choices = self.persona_choices();
            let more = choices.len().saturating_sub(PERSONA_CARDS);
            let personas: Vec<(Record, Option<String>)> = choices
                .into_iter()
                .take(PERSONA_CARDS)
                .map(|r| (r.clone(), self.library.portrait_path(&r.portrait)))
                .collect();
            let kept = (!name.is_empty()).then(|| match self.library.persona_named(&name) {
                Some(r) if r.description == description && r.portrait == photo && r.color == color => Kept::Yes,
                Some(_) => Kept::Changed,
                None => Kept::No,
            });
            (personas, more, kept)
        } else {
            (Vec::new(), 0, None)
        };
        let more_open = self.menu == Some(Menu::Personas);
        let Some(form) = self.character_form() else {
            return;
        };

        let (title, note, submit, labels, hints) = match &subject {
            Subject::Player if partner.is_some() => (
                partner.as_ref().map_or_else(String::new, |p| format!("Who is {p} talking to?")),
                "You, in this chat: the AI plays only them, and never speaks or acts for you. Star a persona to skip \
                 this next time.",
                if editing { "Save" } else { "Begin" },
                ["Name", "Description"],
                ["Your name", "Who you are to them: background, appearance, what you want…"],
            ),
            Subject::Player => (
                world.as_ref().map_or_else(|| "Who are you?".to_owned(), |w| format!("Who are you in {w}?")),
                "Your character in this story. The AI plays everyone else, and never speaks or acts for you.",
                if editing { "Save" } else { "Begin" },
                ["Name", "Description"],
                ["Your character's name", "Who you are: background, appearance, what you want…"],
            ),
            Subject::Member(_) | Subject::NewMember => (
                if subject == Subject::NewMember { "New character" } else { "Edit character" }.to_owned(),
                if partner.is_some() {
                    "For this chat only: the character library keeps its own copy."
                } else {
                    "For this story only: the character library keeps its own copies."
                },
                if subject == Subject::NewMember { "Add" } else { "Save" },
                ["Name", "Description"],
                ["Their name", "Who they are: role, personality, appearance, how they speak…"],
            ),
            Subject::Generate { request, .. } => (
                "Generate a character".to_owned(),
                "Say who you need, or leave it empty for a surprise. The AI writes them to fit this story; you review them before they join.",
                if request.is_some() { "Generating…" } else { "Generate" },
                ["Idea", ""],
                ["e.g. a grumpy innkeeper who knows more than she lets on", ""],
            ),
            Subject::Scene => (
                "The scene".to_owned(),
                "Where the story is now and what it is like there. The AI reads it before every reply, and changes it when the story moves on.",
                "Save",
                ["Scene", ""],
                ["e.g. Peeta's kitchen, before dawn; warm bread, rain on the windows", ""],
            ),
            Subject::Direction(_) => (
                "Direction".to_owned(),
                "How the AI tells this story: which model, how much it thinks, how boldly and at what length. To \
                 tell it something out of character, press OOC in the composer.",
                "Save",
                ["Note", ""],
                ["e.g. Slow-burn and grounded; let me drive the plot. Tone, pacing, what to avoid…", ""],
            ),
            // Drawn by `draw_memories`.
            Subject::Memory => return,
        };
        let error = match &generate {
            Some((_, error)) => error.clone(),
            None => taken.then(|| format!("Someone in this story is already called {name}.")).or(pick_error),
        };
        let name_x = if photo_path.is_some() { PHOTO + 14.0 } else { 0.0 };

        let width = WIDTH.min(area.w - 48.0);
        let inner = width - 48.0;
        let note = p.layout(note, theme::SMALL, Some(inner));
        let note_h = (note.height() + 14.0).max(44.0);
        // Generating and the scene show one field alone: the first.
        let (body_field, body_min) = if single { (NAME, IDEA_MIN_H) } else { (DESCRIPTION, DESCRIPTION_MIN_H) };
        let body = form.fields.layout(p, body_field, inner);
        let body_h = (body.height() + 2.0 * FIELD_PAD.1).max(body_min);
        let name_layout = (!single).then(|| form.fields.layout(p, NAME, inner - name_x));
        let name_h = name_layout.as_ref().map_or(0.0, |l| l.line_height() + 2.0 * FIELD_PAD.1);
        let error = error.map(|e| p.layout(&e, theme::SMALL, Some(inner)));
        let error_h = error.as_ref().map_or(0.0, |e| e.height() + 12.0);
        let name_block = if name_layout.is_some() { 22.0 + name_h + 20.0 } else { 0.0 };
        // The personas, as cards of two columns: face, name and the note
        // telling apart those of the same name; the rest are a search away.
        let card_w = ((inner - 8.0) * 0.5).floor();
        let card_rows = personas.len().div_ceil(2) as f32;
        let more_h = if more > 0 { 34.0 } else { 0.0 };
        let personas_h =
            if personas.is_empty() { 0.0 } else { 22.0 + card_rows * (PERSONA_H + 8.0) - 8.0 + more_h + 20.0 };
        let direction_h = match subject {
            Subject::Direction(_) if you.is_some() => DIRECTION_H + DIRECTION_ROW,
            Subject::Direction(_) => DIRECTION_H,
            _ => 0.0,
        };
        let height = 24.0 + 30.0 + note_h + personas_h + direction_h + name_block + 22.0 + body_h + error_h + FOOTER_H;
        // Never taller than the window (at any zoom): what does not fit
        // scrolls, above buttons that stay in sight.
        let card_h = height.min((area.h - 32.0).max(FOOTER_H + 120.0));
        // As a dialog it arrives like every modal: dimming in, rising a little.
        let appear = if editing { ui.appear(id(("modal", "dialog"))) } else { 1.0 };
        let card = Rect::new(
            area.x + ((area.w - width) * 0.5).round(),
            (area.y + ((area.h - card_h) * 0.42).max(16.0) + 10.0 * (1.0 - appear)).round(),
            width,
            card_h,
        );
        let view = Rect::new(card.x, card.y + 1.0, card.w, card.h - FOOTER_H + 11.0);
        if ui.hovered(card) {
            form.scroll += ui.scroll;
            ui.scroll = 0.0;
        }
        form.scroll = form.scroll.clamp(0.0, height - card_h);
        let scroll = form.scroll.round();
        // Content scrolled out of sight must not react: away from the view,
        // nothing in it does.
        if !view.contains(ui.mouse) {
            ui.blocker = Some(Rect::new(-1e9, -1e9, 2e9, 2e9));
        }
        if editing {
            p.rect(area, fade(t.scrim, appear), 0.0);
        }
        p.shadow(Rect::new(card.x, card.y + 8.0, card.w, card.h), fade(t.shadow, appear), theme::RADIUS + 4.0, 32.0);
        p.bordered(card, t.surface, theme::RADIUS + 4.0, 1.0, t.border_strong);
        let clip = p.push_clip(view);

        let x = card.x + 24.0;
        let mut y = card.y + 24.0 - scroll;
        let mut title = p.layout(&title, theme::TITLE, None);
        title.truncate(p.fonts, inner);
        p.text(&title, x, y, t.text);
        y += 30.0;
        p.text(&note, x, y + 6.0, t.text_muted);
        y += note_h;

        let (mut picked, mut open_more) = (None, None);
        if !personas.is_empty() {
            p.label("PLAY AS", Style { size: 10.5, ..theme::CAPTION }, x, y, t.text_faint);
            let top = y + 22.0;
            for (index, (record, path)) in personas.iter().enumerate() {
                let (column, row) = ((index % 2) as f32, (index / 2) as f32);
                let card = Rect::new(x + column * (card_w + 8.0), top + row * (PERSONA_H + 8.0), card_w, PERSONA_H);
                let chosen = names::same(&record.name, &name)
                    && record.description == description
                    && record.portrait == photo
                    && record.color == color;
                let hovered = ui.hovered(card);
                let hover = ui.anim(id(("persona", &record.id)), f32::from(u8::from(hovered)));
                let ink = theme::character_color(&t, &record.name, &record.color);
                if chosen {
                    p.bordered(card, mix(t.surface, t.accent, 0.08), theme::RADIUS, 1.0, fade(t.accent, 0.7));
                } else {
                    p.bordered(
                        card,
                        mix(t.surface, t.hover, hover),
                        theme::RADIUS,
                        1.0,
                        mix(t.border, t.border_strong, hover),
                    );
                }
                let face = Rect::new(card.x + 10.0, card.y + (PERSONA_H - 36.0) * 0.5, 36.0, 36.0);
                portrait(p, path.as_deref(), (&record.name, &record.color), face, 18.0);
                p.bordered(Rect::new(face.x - 2.0, face.y - 2.0, 40.0, 40.0), [0.0; 4], 20.0, 1.5, fade(ink, 0.7));
                let text_x = face.right() + 12.0;
                let width = card.right() - 10.0 - text_x;
                let mut label = p.layout(&record.name, theme::LABEL, None);
                label.truncate(p.fonts, width);
                let about = if record.comment.is_empty() {
                    record.description.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("No description")
                } else {
                    record.comment.as_str()
                };
                let mut note = p.layout(about, theme::SMALL, None);
                note.truncate(p.fonts, width);
                let block = label.height() + 1.0 + note.height();
                let line_y = card.y + ((PERSONA_H - block) * 0.5).round();
                p.text(&label, text_x, line_y, t.text);
                p.text(&note, text_x, line_y + label.height() + 1.0, t.text_muted);
                if hovered {
                    ui.cursor = CursorIcon::Pointer;
                    if ui.clicked(card) {
                        picked = Some(index);
                    }
                }
            }
            if more > 0 {
                let total = personas.len() + more;
                let label = format!("All {total} personas…");
                let more_w = p.layout(&label, theme::LABEL, None).width() + 24.0;
                let rect = Rect::new(x - 6.0, top + card_rows * (PERSONA_H + 8.0), more_w, 28.0);
                if button(p, ui, rect, &label, ButtonStyle::Ghost, !more_open) {
                    open_more = Some(rect);
                }
            }
            y += personas_h;
        }

        if let Some(path) = &photo_path {
            draw_photo(p, ui, Rect::new(x, y, PHOTO, PHOTO), path.as_deref(), &name, form, actions);
        }
        let mut color_anchor = None;
        if let Some(layout) = name_layout {
            p.label(labels[0], theme::LABEL, x + name_x, y, t.text);
            // Their colour, beside their name.
            if photo_path.is_some() {
                let rect = Rect::new(x + inner - 112.0, y - 4.0, 112.0, 24.0);
                let shown = theme::character_color(&t, &name, &form.color);
                if color_button(p, ui, rect, shown, &form.color, form.picker.is_some()) {
                    let auto = theme::character_color(&t, &name, "");
                    form.picker = if form.picker.is_some() { None } else { Some(ColorPicker::new(&form.color, auto)) };
                }
                color_anchor = Some(rect);
            }
            y += 22.0;
            form.fields.draw(NAME, p, ui, Rect::new(x + name_x, y, inner - name_x, name_h), layout, hints[0], true);
            y += name_h + 20.0;
        }
        let (mut model_menu, mut edit_you) = (None, false);
        if let Subject::Direction(direction) = subject {
            if let Some(you) = &you {
                p.label("You", theme::LABEL, x, y + 8.0, t.text);
                edit_you = dropdown(p, ui, Rect::new(x, y + 30.0, inner, 32.0), (None, you), false);
                y += DIRECTION_ROW;
            }
            if let Some((model, effort)) = &story_model {
                model_menu = model_choices(p, ui, (x, y + 8.0, inner), (model, effort), open_menu);
            }
            if let Some(chosen) = direction_choices(p, ui, (x, y + 8.0 + DIRECTION_ROW, inner), direction) {
                form.subject = Subject::Direction(chosen);
            }
            y += DIRECTION_H;
        }
        let (label, hint) = if single { (labels[0], hints[0]) } else { (labels[1], hints[1]) };
        p.label(label, theme::LABEL, x, y, t.text);
        // Keep who the user plays, to start other stories as.
        let mut keep = false;
        match kept {
            Some(Kept::Yes) => {
                let text = p.layout("✓ Saved as a persona", theme::SMALL, None);
                p.text(&text, x + inner - text.width(), y, t.text_faint);
            }
            Some(state) => {
                let label = if state == Kept::Changed { "Update persona" } else { "Save as persona" };
                let button_w = p.layout(label, theme::LABEL, None).width() + 20.0;
                keep = button(
                    p,
                    ui,
                    Rect::new(x + inner - button_w + 8.0, y - 5.0, button_w, 26.0),
                    label,
                    ButtonStyle::Ghost,
                    true,
                );
            }
            None => {}
        }
        y += 22.0;
        form.fields.draw(body_field, p, ui, Rect::new(x, y, inner, body_h), body, hint, true);
        y += body_h;
        if let Some(index) = picked {
            self.play_as(index);
        }
        if let Some(anchor) = open_more {
            self.open_library_menu(Menu::Personas, anchor);
        }
        if let Some((menu, anchor)) = model_menu {
            self.open_library_menu(menu, anchor);
        }
        if keep {
            self.library.save_persona(&name, (&description, &photo, &color), actions);
        }
        if let Some(error) = &error {
            p.text(error, x, y + 8.0, t.danger);
        }
        p.set_clip(clip);
        ui.blocker = shield;
        // Keep the caret in sight as it moves, but not against the wheel.
        if let Some(form) = self.character_form()
            && let Some(caret) = form.fields.caret()
        {
            let at = (caret.x, caret.y - view.y + scroll);
            if form.caret_at.is_some_and(|before| before != at) {
                let (top, bottom) = (view.y + 8.0, view.bottom() - 8.0);
                form.scroll += (caret.bottom() - bottom).max(0.0) - (top - caret.y).max(0.0);
                ui.animating = true;
            }
            form.caret_at = Some(at);
        }
        if height > card_h {
            // What scrolls ends at a hairline over the buttons.
            p.rect(Rect::new(card.x + 1.0, view.bottom(), card.w - 2.0, 1.0), t.border, 0.0);
        }
        let y = card.bottom() - FOOTER_H + 24.0;

        let ready = match generate {
            Some((busy, _)) => !busy,
            None => matches!(subject, Subject::Scene | Subject::Direction(_)) || (!name.is_empty() && !taken),
        };
        let shortcut = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let tip =
            p.layout(&format!("{shortcut} to {}", submit.trim_end_matches('…').to_lowercase()), theme::TINY, None);
        if ready {
            p.text(&tip, x, y + (34.0 - tip.height()) * 0.5, t.text_faint);
        }
        let submit_rect = Rect::new(x + inner - 120.0, y, 120.0, 34.0);
        let mut cancelled = false;
        if editing {
            cancelled =
                button(p, ui, Rect::new(submit_rect.x - 98.0, y, 90.0, 34.0), "Cancel", ButtonStyle::Ghost, true);
        }
        if button(p, ui, submit_rect, submit, ButtonStyle::Primary, ready) {
            self.submit_form(actions);
        } else if cancelled {
            self.character_form = None;
        } else if edit_you {
            // Who the user is has a form of its own; the direction so far is kept.
            self.submit_form(actions);
            self.edit_player();
        }
        // The colour picker, over everything else.
        ui.blocker = covered;
        if let (Some(form), Some(anchor)) = (self.character_form(), color_anchor)
            && let Some(picker) = &mut form.picker
        {
            let auto = theme::character_color(&t, &name, "");
            let pick = picker.draw(p, ui, anchor, &form.color, auto);
            form.picked(pick);
        }
    }

    /// Draws the memories dialog over `area`: every memory in its own
    /// field (in a list that scrolls when long) with a button removing it,
    /// a button adding one, and Save and Cancel.
    fn draw_memories(&mut self, p: &mut Painter, ui: &mut Ui, area: Rect, actions: &mut Vec<Action>) {
        let t = p.theme;
        let Some(form) = self.character_form() else {
            return;
        };
        let width = MEMORY_WIDTH.min(area.w - 48.0);
        let inner = width - 48.0;
        let field_w = inner - REMOVE - 8.0;
        let saved = memories(&form.fields).len();
        let query = form.search.text(0).trim().to_owned();
        let listed = form.listed();
        let search_h = if saved >= SEARCH_FROM || !query.is_empty() { 38.0 + 12.0 } else { 0.0 };
        let note = p.layout(
            "What this story must not forget. The AI adds to these as things happen and reads them before every reply, even after \
             the conversation is summarised.",
            theme::SMALL,
            Some(inner),
        );
        let note_h = note.height() + 16.0;
        // Each listed memory's field, laid out to know the list's height.
        let layouts: Vec<_> = listed.iter().map(|&i| form.fields.layout(p, i, field_w)).collect();
        let heights: Vec<f32> = layouts.iter().map(|l| l.height() + 2.0 * FIELD_PAD.1).collect();
        let content_h = heights.iter().sum::<f32>() + MEMORY_GAP * heights.len().saturating_sub(1) as f32;
        // Title, note, search, the add button and the footer around the list.
        let chrome = 24.0 + 30.0 + note_h + search_h + 12.0 + 30.0 + 24.0 + 34.0 + 24.0;
        let list_h = content_h.min((area.h - 32.0 - chrome).max(48.0));
        let height = chrome + list_h;
        let appear = ui.appear(id(("modal", "dialog")));
        let card = Rect::new(
            area.x + ((area.w - width) * 0.5).round(),
            (area.y + ((area.h - height) * 0.42).max(16.0) + 10.0 * (1.0 - appear)).round(),
            width,
            height,
        );
        p.rect(area, fade(t.scrim, appear), 0.0);
        p.shadow(Rect::new(card.x, card.y + 8.0, card.w, card.h), fade(t.shadow, appear), theme::RADIUS + 4.0, 32.0);
        p.bordered(card, t.surface, theme::RADIUS + 4.0, 1.0, t.border_strong);

        let x = card.x + 24.0;
        let mut y = card.y + 24.0;
        p.label("Memories", theme::TITLE, x, y, t.text);
        let count = match saved {
            0 => "None yet".to_owned(),
            1 => "1 memory".to_owned(),
            many => format!("{many} memories"),
        };
        let count = p.layout(&count, theme::SMALL, None);
        p.text(&count, x + inner - count.width(), y + 6.0, t.text_faint);
        y += 30.0;
        p.text(&note, x, y + 6.0, t.text_muted);
        y += note_h;
        if search_h > 0.0 {
            let field = Rect::new(x, y, inner, 38.0);
            let layout = form.search.layout(p, 0, inner);
            let was_idle = form.search.idle();
            form.search.draw(0, p, ui, field, layout, "Search memories", true);
            if was_idle && !form.search.idle() {
                form.searching(true);
            }
            if !query.is_empty() {
                let found = p.layout(&format!("{} of {saved}", listed.len()), theme::SMALL, None);
                let at = field.right() - FIELD_PAD.0 - found.width();
                p.text(&found, at, field.y + (field.h - found.height()) * 0.5, t.text_faint);
            }
            y += search_h;
        }

        // The list, scrolled; a field added just now is scrolled into view.
        let list = Rect::new(x, y, inner, list_h);
        if ui.hovered(list) {
            form.scroll += ui.scroll;
        }
        form.scroll = form.scroll.clamp(0.0, (content_h - list_h).max(0.0));
        let in_list = list.contains(ui.mouse);
        let clip = p.push_clip(Rect::new(list.x - 2.0, list.y, list.w + 4.0, list.h));
        let mut row_y = list.y - form.scroll;
        let mut remove = None;
        let was_idle = form.fields.idle();
        for (row, (&index, layout)) in listed.iter().zip(layouts).enumerate() {
            let field = Rect::new(x, row_y, field_w, heights[row]);
            row_y += heights[row] + MEMORY_GAP;
            if field.bottom() < list.y || field.y > list.bottom() {
                continue;
            }
            // What the search found, marked over the text.
            let line_h = layout.line_height();
            let marks: Vec<Rect> = occurrences(form.fields.text(index), &query)
                .into_iter()
                .flat_map(|found| layout.selection_spans(found.start, found.end, false).collect::<Vec<_>>())
                .map(|(x0, x1, top)| {
                    Rect::new(field.x + FIELD_PAD.0 + x0, field.y + FIELD_PAD.1 + top, x1 - x0, line_h)
                })
                .collect();
            form.fields.draw(index, p, ui, field, layout, "e.g. Katniss promised Prim she would come home.", in_list);
            for mark in marks {
                p.rect(mark, fade(t.accent, 0.28), 3.0);
            }
            let cross =
                Rect::new(field.right() + 8.0, field.y + (heights[row].min(40.0) - REMOVE) * 0.5, REMOVE, REMOVE);
            if button(p, ui, cross, "×", ButtonStyle::Ghost, in_list) {
                remove = Some(index);
            }
        }
        if listed.is_empty() {
            let nothing = p.layout(&format!("No memory mentions “{query}”."), theme::SMALL, Some(inner));
            p.text(&nothing, x, list.y + 14.0, t.text_faint);
        }
        if was_idle && !form.fields.idle() {
            form.searching(false);
        }
        p.set_clip(clip);
        if let Some(index) = remove {
            form.fields.remove(index);
        }
        y += list_h + 12.0;
        if button(p, ui, Rect::new(x - 8.0, y, 132.0, 30.0), "+ Add memory", ButtonStyle::Ghost, true) {
            // A new memory matches no search: it would hide.
            form.search.replace(0, "");
            form.searching(false);
            form.fields.push("");
            form.scroll = f32::MAX;
        }
        y += 30.0 + 24.0;

        let shortcut = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let find = if cfg!(target_os = "macos") { "Cmd+F" } else { "Ctrl+F" };
        let tip = p.layout(&format!("Enter adds a memory, {find} searches, {shortcut} saves"), theme::TINY, None);
        p.text(&tip, x, y + (34.0 - tip.height()) * 0.5, t.text_faint);
        let save = Rect::new(x + inner - 120.0, y, 120.0, 34.0);
        let cancelled = button(p, ui, Rect::new(save.x - 98.0, y, 90.0, 34.0), "Cancel", ButtonStyle::Ghost, true);
        if button(p, ui, save, "Save", ButtonStyle::Primary, true) {
            self.submit_form(actions);
        } else if cancelled {
            self.character_form = None;
        }
    }
}

/// Draws a cast member's portrait at `rect` (the file at `path`, or the
/// initial of `name`): clicking it picks another, its × removes it.
fn draw_photo(
    p: &mut Painter,
    ui: &mut Ui,
    rect: Rect,
    path: Option<&str>,
    name: &str,
    form: &mut CharacterForm,
    actions: &mut Vec<Action>,
) {
    let t = p.theme;
    let hovered = ui.hovered(rect) && !form.picking;
    portrait(p, path, (name, &form.color), rect, theme::RADIUS_SM);
    p.bordered(rect, [0.0; 4], theme::RADIUS_SM, 1.0, if hovered { t.border_focus } else { t.border });
    if hovered || form.portrait.is_empty() || form.picking {
        let strip = Rect::new(rect.x + 1.0, rect.bottom() - 19.0, rect.w - 2.0, 18.0);
        p.rect(strip, fade(t.bg, 0.82), theme::RADIUS_SM - 1.0);
        let label = if form.picking {
            "…"
        } else if form.portrait.is_empty() {
            "Add"
        } else {
            "Change"
        };
        p.label_centered(label, theme::TINY, strip, t.text);
    }
    if !hovered {
        return;
    }
    ui.cursor = CursorIcon::Pointer;
    let cross = Rect::new(rect.right() - 19.0, rect.y + 3.0, 16.0, 16.0);
    if !form.portrait.is_empty() {
        let on_cross = cross.contains(ui.mouse);
        p.rect(cross, fade(t.bg, if on_cross { 0.95 } else { 0.75 }), 8.0);
        p.label_centered("×", theme::TINY, cross, if on_cross { t.text } else { t.text_muted });
        if on_cross {
            if ui.clicked(cross) {
                form.portrait.clear();
            }
            return;
        }
    }
    if ui.clicked(rect) {
        form.picking = true;
        form.pick_error = None;
        actions.push(Action::PickPortrait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Reasoning;

    #[test]
    fn a_story_asks_who_you_are_before_it_begins() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.play("w".into());
        assert!(chat.current().needs_player() && !chat.current().playable());
        chat.sync_character_form();
        let mut actions = Vec::new();
        chat.submit_form(&mut actions);
        assert!(chat.character_form.is_some(), "a name is required");

        chat.character_form().unwrap().fields.insert("  Gale ");
        chat.submit_form(&mut actions);
        // Begin saves the story at once, so it is listed before anyone writes.
        assert!(matches!(&actions[..], [Action::SaveSession(s)] if s.messages.is_empty() && s.player.is_some()));
        assert!(!chat.current().is_fresh());
        assert_eq!(chat.current().player.as_ref().map(|p| p.name.as_str()), Some("Gale"));
        assert!(chat.current().playable());
        chat.sync_character_form();
        assert!(chat.character_form.is_none());

        // Renamed before anything was said: no former name lingers.
        chat.edit_player();
        chat.character_form().unwrap().fields.replace(NAME, "Hawthorne");
        chat.submit_form(&mut Vec::new());
        chat.edit_player();
        chat.character_form().unwrap().fields.replace(NAME, "Gale");
        chat.submit_form(&mut Vec::new());
        assert!(chat.current().player.as_ref().is_some_and(|p| p.name == "Gale" && p.aliases.is_empty()));

        // Editing later fills in the player and saves a story with messages.
        chat.composer.insert("I wake up.");
        chat.send(&mut actions);
        chat.edit_player();
        let form = chat.character_form().unwrap();
        assert_eq!(form.fields.text(NAME), "Gale");
        form.fields.editor(DESCRIPTION).insert("A hunter.");
        let mut actions = Vec::new();
        chat.submit_form(&mut actions);
        assert!(
            matches!(&actions[..], [Action::SaveSession(s)] if s.player.as_ref().is_some_and(|p| p.description == "A hunter."))
        );
        // Once turns use a name, a rename keeps it.
        chat.edit_player();
        chat.character_form().unwrap().fields.replace(NAME, "Hawthorne");
        chat.submit_form(&mut Vec::new());
        assert!(chat.current().player.as_ref().is_some_and(|p| p.aliases == ["Gale"]));
    }

    #[test]
    fn personas_are_played_and_saved() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        let gale = openrp_core::Persona {
            id: "g".into(),
            name: "Gale".into(),
            description: "A hunter.".into(),
            portrait: "g.png".into(),
            favorite: true,
            ..Default::default()
        };
        chat.library_loaded(Vec::new(), Vec::new(), vec![gale], openrp_core::Portraits::at("p".into()));

        // A new story asks who you are with the starred persona filled in.
        chat.play("w".into());
        chat.sync_character_form();
        let form = chat.character_form().unwrap();
        assert_eq!(
            (form.fields.text(NAME), form.fields.text(DESCRIPTION), form.portrait.as_str()),
            ("Gale", "A hunter.", "g.png")
        );
        let mut actions = Vec::new();
        chat.submit_form(&mut actions);
        let player = chat.current().player.clone().unwrap();
        assert_eq!(
            (player.name.as_str(), player.portrait.as_str()),
            ("Gale", "g.png"),
            "begun as the persona, portrait and all"
        );

        // Past six, the rest are searched in a menu.
        let more: Vec<openrp_core::Persona> = (0..8)
            .map(|i| openrp_core::Persona { id: format!("p{i}"), name: format!("P{i}"), ..Default::default() })
            .collect();
        chat.library_loaded(Vec::new(), Vec::new(), more, openrp_core::Portraits::at("p".into()));
        chat.edit_player();
        let rue = chat.persona_choices().iter().position(|r| r.name == "P7").unwrap();
        chat.play_as(rue);
        assert_eq!(chat.character_form().unwrap().fields.text(NAME), "P7");
        chat.character_form = None;

        // What is typed is saved as a persona, or updates the one of its name.
        let mut actions = Vec::new();
        chat.library.save_persona("Rue", ("Quick.", "", "#3e63dd"), &mut actions);
        assert!(matches!(&actions[..], [Action::SavePersona(p)] if p.name == "Rue" && p.color == "#3e63dd"));
        assert_eq!(chat.library.list(Kind::Persona).len(), 9);
    }

    #[test]
    fn colours_follow_who_they_belong_to() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        let gale = openrp_core::Persona {
            id: "g".into(),
            name: "Gale".into(),
            color: "#46a758".into(),
            favorite: true,
            ..Default::default()
        };
        chat.library_loaded(Vec::new(), Vec::new(), vec![gale], openrp_core::Portraits::at("p".into()));

        // A persona's colour comes with them into a story.
        chat.play("w".into());
        chat.sync_character_form();
        assert_eq!(chat.character_form().unwrap().color, "#46a758");
        assert_eq!(chat.player_choice().as_deref(), Some("g"), "still exactly the persona");
        chat.character_form().unwrap().picked(Pick::Set("#e5484d".into()));
        assert_eq!(chat.player_choice(), None, "a new colour: no longer the persona as saved");
        let mut actions = Vec::new();
        chat.submit_form(&mut actions);
        assert_eq!(chat.current().player.as_ref().map(|p| p.color.as_str()), Some("#e5484d"));

        // A member's colour is edited in their dialog, and Auto clears it.
        chat.create_member();
        chat.character_form().unwrap().fields.insert("Rue");
        chat.character_form().unwrap().picked(Pick::Set("#ffc53d".into()));
        chat.submit_form(&mut actions);
        assert_eq!(chat.current().cast[0].color, "#ffc53d");
        chat.edit_member(0);
        let form = chat.character_form().unwrap();
        assert_eq!(form.color, "#ffc53d", "shown when edited again");
        form.picker = Some(ColorPicker::new(&form.color, [0.0; 4]));
        form.picked(Pick::Set(String::new()));
        form.picked(Pick::Close);
        assert!(form.picker.is_none());
        chat.submit_form(&mut actions);
        assert!(chat.current().cast[0].color.is_empty(), "back to Auto");

        // Storing a member keeps their colour in the library.
        chat.current().cast[0].color = "#8e4ec6".into();
        let member = chat.current().cast[0].clone();
        chat.library.store_character(&member, &mut actions);
        assert_eq!(chat.library.get(Kind::Character, &member.id).map(|r| r.character().color), Some("#8e4ec6".into()));
    }

    #[test]
    fn the_cast_is_created_edited_and_generated() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.play("w".into());
        chat.current().player = Some(Player { name: "Gale".into(), ..Player::default() });
        let mut actions = Vec::new();

        chat.create_member();
        chat.character_form().unwrap().fields.insert("gale");
        chat.submit_form(&mut actions);
        assert!(chat.character_form.is_some(), "the player's name is taken");
        chat.create_member();
        chat.character_form().unwrap().fields.insert("Rue");
        chat.submit_form(&mut actions);
        assert!(chat.current().cast.first().is_some_and(|m| m.name == "Rue" && m.present && !m.id.is_empty()));

        chat.edit_member(0);
        chat.character_form().unwrap().fields.editor(DESCRIPTION).insert("From District 11.");
        chat.submit_form(&mut actions);
        assert_eq!(chat.current().cast[0].description, "From District 11.");
        assert_eq!(actions.len(), 2, "a begun story is saved with every change");
        actions.clear();

        // A portrait picked in the dialog is the member's once saved; the
        // library form, not picking, is left alone.
        chat.edit_member(0);
        chat.character_form().unwrap().picking = true;
        chat.portrait_picked(Ok(Some("rue.png".into())));
        assert!(!chat.character_form().unwrap().picking);
        chat.submit_form(&mut actions);
        assert_eq!(chat.current().cast[0].portrait, "rue.png");
        chat.edit_member(0);
        assert_eq!(chat.character_form().unwrap().portrait, "rue.png", "kept when edited again");
        chat.character_form = None;
        actions.clear();

        // Generating sends the idea, and its answer becomes a new member to review.
        chat.generate_member();
        chat.submit_form(&mut actions);
        let Some(Action::GenerateCharacter(job)) = actions.pop() else { panic!("not generated") };
        assert!(job.idea == tools::SURPRISE && job.instructions.ends_with("Rue"));
        chat.submit_form(&mut actions);
        assert!(actions.is_empty(), "one request at a time");
        chat.character_generated(job.conversation, job.request + 1, Ok(None));
        assert!(
            matches!(chat.character_form().unwrap().subject, Subject::Generate { request: Some(_), .. }),
            "a stale answer is dropped"
        );
        let call = ToolCall {
            call_id: "c".into(),
            name: tools::CREATE_CHARACTER.into(),
            arguments: r#"{"name":"Cato","description":"A career."}"#.into(),
            extra: String::new(),
        };
        chat.character_generated(job.conversation, job.request, Ok(Some(call)));
        let form = chat.character_form().unwrap();
        assert!(form.subject == Subject::NewMember && form.fields.text(DESCRIPTION) == "A career.");
        chat.submit_form(&mut actions);
        assert_eq!(chat.current().cast.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Rue", "Cato"]);

        // A failed request can be sent again.
        chat.generate_member();
        chat.submit_form(&mut actions);
        let Some(Action::GenerateCharacter(job)) = actions.pop() else { panic!("not generated") };
        chat.character_generated(job.conversation, job.request, Ok(None));
        assert!(matches!(&chat.character_form().unwrap().subject, Subject::Generate { request: None, error: Some(_) }));
    }

    #[test]
    fn memories_are_found_by_a_search() {
        assert_eq!(occurrences("Lyra owes LYRA's brother", "lyra"), [0..4, 10..14]);
        assert_eq!(occurrences("Zoë and zoË", "ZOË"), [0..4, 9..13], "case beyond ASCII");
        assert!(occurrences("Anything", "").is_empty());
        assert!(occurrences("ab", "abc").is_empty(), "never past the end");

        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.play("w".into());
        chat.current().memories = vec![
            "Lyra owes Anakin.".into(),
            "The ship is blacked out.".into(),
            "Anakin hates sand.".into(),
            "Four.".into(),
        ];
        chat.edit_memories();
        let form = chat.character_form().unwrap();
        assert!(!form.search.idle(), "a long list opens on its search");
        form.insert("anakin");
        assert_eq!(form.listed(), [0, 2]);
        form.search.replace(0, "nobody");
        assert!(form.listed().is_empty());
        form.search.replace(0, "sand");
        // Enter goes to the first memory found, where × or editing works.
        let enter = |chat: &mut Chat| {
            let form = chat.character_form().unwrap();
            if let Some(&first) = form.listed().first() {
                form.searching(false);
                form.fields.focus(first);
            }
        };
        enter(&mut chat);
        let form = chat.character_form().unwrap();
        assert_eq!((form.search.idle(), form.fields.focused()), (true, 2));
        form.fields.remove(2);
        let mut actions = Vec::new();
        chat.submit_form(&mut actions);
        assert_eq!(chat.current().memories, ["Lyra owes Anakin.", "The ship is blacked out.", "Four."]);
    }

    #[test]
    fn memories_and_the_note_are_edited_by_hand() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.play("w".into());
        chat.current().player = Some(Player { name: "Gale".into(), ..Player::default() });
        chat.current().memories = vec!["One.".into(), "Two.".into()];
        let mut actions = Vec::new();

        chat.edit_memories();
        let form = chat.character_form().unwrap();
        assert_eq!(
            (form.fields.count(), form.fields.text(0), form.fields.text(1)),
            (2, "One.", "Two."),
            "a field each"
        );
        form.fields.insert(" Changed.");
        form.fields.remove(1);
        form.fields.push(" - Three\n is   new. ");
        form.fields.push("  ");
        chat.submit_form(&mut actions);
        assert_eq!(
            chat.current().memories,
            ["One. Changed.", "Three is new."],
            "edited, removed, added; blanks dropped"
        );

        // Cancelled, nothing changes; with none yet, there is a field to start in.
        chat.current().memories.clear();
        chat.edit_memories();
        let form = chat.character_form().unwrap();
        assert_eq!(form.fields.count(), 1);
        form.fields.insert("Lost.");
        chat.character_form = None;
        assert!(chat.current().memories.is_empty());

        chat.edit_direction();
        let form = chat.character_form().unwrap();
        form.fields.insert(" Slow burn. ");
        let wild = Direction { creativity: Creativity::Wild, length: Length::Long };
        form.subject = Subject::Direction(wild);
        chat.submit_form(&mut actions);
        let current = chat.current();
        assert_eq!((current.note.as_str(), current.direction), ("Slow burn.", wild));
        let id = chat.current().id;
        let state = chat.state(id).unwrap();
        let (note, _) = state.rsplit_once("\n\n").unwrap();
        assert!(note.ends_with("Slow burn."), "the note comes last, before what to do now: {state}");
        assert!(
            matches!(actions.last(), Some(Action::SaveSession(s)) if s.note == "Slow burn." && s.direction == wild && s.memories.is_empty())
        );
    }

    #[test]
    fn the_scene_is_set_by_hand() {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.play("w".into());
        chat.current().player = Some(Player { name: "Gale".into(), ..Player::default() });
        chat.current().scene = "The Hob.".into();
        let mut actions = Vec::new();

        chat.edit_scene();
        let form = chat.character_form().unwrap();
        assert_eq!(form.fields.text(NAME), "The Hob.");
        form.fields.insert(" Smoky.");
        chat.submit_form(&mut actions);
        assert!(chat.character_form.is_none());
        assert!(matches!(&actions[..], [Action::SaveSession(s)] if s.scene == "The Hob. Smoky."));
        let id = chat.current().id;
        assert!(chat.state(id).unwrap().contains("# The scene\n\nThe Hob. Smoky."), "the next reply reads it");

        // Emptied, the model sets it afresh.
        chat.edit_scene();
        chat.character_form().unwrap().fields = Fields::new([text_editor(""), text_editor("")], [true, true]);
        chat.submit_form(&mut actions);
        assert!(chat.current().scene.is_empty());
    }
}
