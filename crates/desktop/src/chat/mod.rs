//! Main screen: sidebar of saved sessions, messages, composer, menus,
//! Spotlight, the settings (a modal) and the worlds, characters and
//! personas pages.
//!
//! A session is a story played in a world (Play on a world starts one, and
//! its cast, characters present or absent, lives in `cast.rs`) or a chat
//! with one character.
//!
//! The screen never touches the disk or network itself: it emits [`Action`]s
//! (send, save, …) that the app carries out on worker threads, and receives
//! their results through the `*_loaded` / `stream_*` methods. Streaming,
//! retries, compaction and the system prompt live in `stream.rs`; writing
//! the user's next message for them (impersonation) in `impersonate.rs`.

#[cfg(test)]
mod bench;
mod cast;
mod composer;
mod context;
mod dialog;
mod dice;
mod echo;
pub mod export;
mod history;
mod home;
mod impersonate;
mod menu;
mod messages;
mod names;
mod notice;
mod partner;
mod recall;
mod sidebar;
#[cfg(test)]
mod snapshot;
mod steer;
mod stream;
mod tools;
mod turns;

use std::sync::atomic::Ordering;

use crate::clipboard::Clipboard;
use openrp_core::{
    CastMember, Direction, Error, Mode, Model, Partner, Player, Role, Session, SessionSummary, StoredMessage,
    Story as StoryFile, Usage, new_id, unix_now,
};
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::CursorIcon;

use crate::app::Action;
use crate::doc::Doc;
use crate::editor::Editor;
use crate::library::{Event as LibraryEvent, Kind, LibraryView, Record, Story, summary};
use crate::look::{Backdrop, Look};
use crate::paint::{Painter, Rect, fade, mix};
use crate::settings::{Provider, Purge, SettingsView, Totals};
use crate::spotlight::{Outcome, Pick, Spotlight};
use crate::text::TextLayout;
use crate::theme::{self, Scheme};
use crate::ui::{Shortcut, Ui, edit_key, id, move_line, primary, shortcut, travel};

use composer::Command;
pub use dialog::GenerateJob;
use history::{History, Place};
use notice::Notice;
use stream::{ActiveStream, Retry, Review};
pub use stream::{MAX_CONTEXT, ReviewJob, SendJob, request_shape};
pub use tools::{generator_tool, review_tool, tool_definitions};

/// Model used until the user picks one.
pub const DEFAULT_MODEL: &str = "claude-sonnet-5.5";
/// Longest a story's title gets, typed or taken from its first prompt.
const TITLE_CHARS: usize = 80;

/// The title a story gets from its first prompt, `text`: named by what is
/// said, not by an out-of-character instruction. One the Steer menu sent
/// names nothing: the next prompt will.
fn title_of(text: &str) -> String {
    if steer::is_nudge(text) {
        return String::new();
    }
    // What the dice showed is set in bold.
    let text = &text.replace("**", "");
    let said = tools::spoken(text);
    let said = if said.is_empty() { tools::instructions(text) } else { said };
    said.lines().next().unwrap_or_default().chars().take(TITLE_CHARS).collect()
}

/// Name of the platform's primary shortcut modifier.
const PRIMARY_KEY: &str = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };

/// How much the model should think before answering. Models accept
/// different efforts (see [`Model::reasoning_levels`]); one the selected
/// model does not accept falls back to [`Reasoning::Auto`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reasoning {
    /// Leave it to the model.
    #[default]
    Auto,
    /// No reasoning.
    Off,
    /// The least reasoning.
    Minimal,
    /// Brief reasoning.
    Low,
    /// Balanced reasoning.
    Medium,
    /// Thorough reasoning.
    High,
    /// More than high.
    ExtraHigh,
    /// As much as the model can.
    Max,
}

impl Reasoning {
    const ALL: [Self; 8] =
        [Self::Auto, Self::Off, Self::Minimal, Self::Low, Self::Medium, Self::High, Self::ExtraHigh, Self::Max];

    /// Value stored in the config file; also the API's effort name.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Off => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::ExtraHigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Parses a config value; unknown values mean [`Reasoning::Auto`].
    #[must_use]
    pub fn from_key(key: Option<&str>) -> Self {
        Self::ALL.into_iter().find(|r| Some(r.key()) == key).unwrap_or_default()
    }

    /// The choices for `model`: Auto plus the efforts it accepts, or every
    /// effort while the model list is unknown.
    fn choices(model: Option<&Model>) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|r| *r == Self::Auto || model.is_none_or(|m| m.reasoning_levels.iter().any(|l| l == r.key())))
            .collect()
    }

    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Off => "Off",
            Self::Minimal => "Minimal",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::ExtraHigh => "Extra high",
            Self::Max => "Max",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::Auto => "Model default",
            Self::Off => "Answer right away",
            Self::Minimal => "Barely think",
            Self::Low => "Think briefly",
            Self::Medium => "Balanced",
            Self::High => "Think it through",
            Self::ExtraHigh => "Think longer",
            Self::Max => "Think as long as needed",
        }
    }
}

/// The model to use when the one picked last is not offered: the default,
/// else the first that can chat (providers list speech, image and embedding
/// models too, which answer a conversation with an error), stable ones
/// before previews, else the first.
fn fallback_model(models: &[Model]) -> Option<&Model> {
    models
        .iter()
        .find(|m| m.id == DEFAULT_MODEL)
        .or_else(|| models.iter().filter(|m| m.chats()).min_by_key(|m| m.trial()))
        .or(models.first())
}

/// `reasoning` if `model` takes it (or the list does not say), else the
/// model's default.
fn usable(models: &[Model], model: &str, reasoning: Reasoning) -> Reasoning {
    let listed = models.iter().find(|m| m.id == model);
    if Reasoning::choices(listed).contains(&reasoning) { reasoning } else { Reasoning::Auto }
}

/// How replies show the model's reasoning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReasoningView {
    /// Never shown.
    Hidden,
    /// A "Thought for …" row that expands on click.
    #[default]
    Collapsed,
    /// Shown in full, streaming live when the server sends it.
    Expanded,
}

impl ReasoningView {
    /// Every choice, in settings order.
    pub const ALL: [Self; 3] = [Self::Hidden, Self::Collapsed, Self::Expanded];

    /// Value stored in the config file.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Collapsed => "collapsed",
            Self::Expanded => "expanded",
        }
    }

    /// Parses a config value; unknown values mean [`ReasoningView::Collapsed`].
    #[must_use]
    pub fn from_key(key: Option<&str>) -> Self {
        Self::ALL.into_iter().find(|v| Some(v.key()) == key).unwrap_or_default()
    }

    /// Name shown in settings.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Hidden => "Hidden",
            Self::Collapsed => "Collapsed",
            Self::Expanded => "Expanded",
        }
    }
}

/// What the main area shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Chat,
    /// The worlds, characters or personas page.
    Library(Kind),
}

/// Drop-down menus.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Model,
    Reasoning,
    /// Slash commands completing the composer text; open while any match.
    Commands,
    /// Library characters to add to the cast, with ways to create or
    /// generate one.
    CastLibrary,
    /// What to do with the cast member at this index.
    Member(usize),
    /// What to do with this conversation (from its sidebar row).
    Session(u64),
    /// The model for work beside the story (from the settings page).
    UtilityModel,
    /// Duplicate, export or delete the record whose form is open.
    Record,
    /// The world to play the character in `Chat::play_character` in.
    PlayIn,
    /// The persona to play as, for the player form.
    Personas,
    /// Ways to move the story on without writing (from the composer).
    Steer,
    /// What the next request is made of (from the header's token count).
    Context,
}

/// What to do with a session once it is read from disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    /// Copy it, as a frame when `true`.
    Duplicate(bool),
    /// Export it: as a readable transcript when `true`, as a story file
    /// otherwise.
    Export(bool),
}

/// One message in a conversation, with its cached layouts.
struct Entry {
    id: u64,
    message: StoredMessage,
    /// The user opened (`true`) or closed the reasoning block; `None`
    /// follows the [`ReasoningView`] setting.
    reasoning_open: Option<bool>,
    /// What a story reply's tool calls show: one bubble per character and
    /// notes. Empty for everything else, which shows `display`.
    parts: Vec<tools::Part>,
    /// Each of `parts` laid out, with the part it was built from.
    part_docs: Vec<(tools::Part, Doc)>,
    /// What the message shows as Markdown (and copies and edits): its
    /// text, or its `parts` when it has any.
    display: String,
    /// The (text bytes, call argument bytes, live) `display` was built for.
    display_key: (usize, usize, bool),
    doc: Option<Doc>,
    /// Display length and boxed-ness the doc was built for.
    doc_key: (usize, bool),
    reasoning_doc: Option<Doc>,
    reasoning_len: usize,
    /// Tool calls the model is writing right now (never saved).
    streaming_calls: Vec<StreamingCall>,
    /// The column's width, the scale and the view of reasoning it was last
    /// laid out for, and the height it had then.
    laid: Option<(f32, f32, ReasoningView)>,
    height: Option<f32>,
}

/// A tool call still being written, shown as it streams in.
struct StreamingCall {
    /// Its position in the response, as the stream identifies it.
    index: u64,
    name: String,
    /// The JSON arguments so far.
    arguments: String,
}

/// How a conversation's replies are told: whether through characters
/// (`roleplay`), the chat partner whose bubbles they are, and whether a
/// name means the user's character (`tools::plays_user`).
pub(super) type Voice<'a> = (bool, Option<&'a str>, &'a dyn Fn(&str) -> bool);

/// A [`Voice`] for a story, with no one the user plays; for tests.
#[cfg(test)]
pub(super) const STORY: Voice<'static> = (true, None, &|_| false);

impl Entry {
    fn new(id: u64, message: StoredMessage) -> Self {
        Self {
            id,
            message,
            reasoning_open: None,
            parts: Vec::new(),
            part_docs: Vec::new(),
            display: String::new(),
            display_key: (usize::MAX, 0, false),
            doc: None,
            doc_key: (0, false),
            reasoning_doc: None,
            reasoning_len: 0,
            streaming_calls: Vec::new(),
            laid: None,
            height: None,
        }
    }

    /// Rebuilds [`Entry::display`] if the message or its calls changed;
    /// `live` while the reply streams (its calls are still previews). In a
    /// `story`, a reply edited into plain text by earlier versions is read
    /// back into bubbles; in a chat with `partner`, every reply is their
    /// bubble. A live story reply stops at the first message by someone
    /// the `user` plays (see [`tools::plays_user`]), as it will be cut.
    fn refresh_display(&mut self, live: bool, (story, partner, user): Voice<'_>) {
        let calls: usize = if live {
            self.streaming_calls.iter().map(|c| c.arguments.len() + 1).sum()
        } else {
            self.message.tool_calls.iter().map(|r| r.call.arguments.len() + 1).sum()
        };
        let key = (self.message.content.len(), calls, live);
        if key == self.display_key {
            return;
        }
        self.display_key = key;
        let reply = self.message.is_reply();
        self.parts = if let Some(partner) = partner.filter(|_| reply) {
            let said = tools::chat_text(&self.message.content, partner, None);
            if said.is_empty() {
                Vec::new()
            } else {
                vec![tools::Part::Said { character: partner.to_owned(), text: said }]
            }
        } else if live {
            tools::parts(self.streaming_calls.iter().map(|c| (c.name.as_str(), c.arguments.as_str())), user)
        } else if !self.message.tool_calls.is_empty() {
            tools::reply_parts(&self.message)
        } else if story && reply {
            tools::parse(&self.message.content)
        } else {
            Vec::new()
        };
        // No narration: a reply with calls shows only what they show.
        let display = if story && self.message.role == Role::User {
            tools::user_display(&self.message.content)
        } else if self.parts.is_empty() && self.message.tool_calls.is_empty() {
            self.message.content.trim_end().to_owned()
        } else {
            tools::display(&self.parts)
        };
        if display != self.display {
            // Not always longer: lay the document out again.
            self.display = display;
            self.doc_key = (usize::MAX, false);
        }
    }

    /// Document `id` of the entry: `0` its reasoning, `1` its message and
    /// from `2` its parts, in that (selection) order.
    fn doc_by_id(&self, id: usize) -> Option<&Doc> {
        match id {
            0 => self.reasoning_doc.as_ref(),
            1 => self.doc.as_ref(),
            k => self.part_docs.get(k - 2).map(|(_, doc)| doc),
        }
    }

    /// Drawn inside a bordered box (prompts and errors) rather than bare.
    fn boxed(&self) -> bool {
        self.message.role == Role::User || self.message.failed
    }

    /// Whether the reasoning text is shown under `view`.
    fn reasoning_shown(&self, view: ReasoningView) -> bool {
        view != ReasoningView::Hidden
            && !self.message.reasoning.is_empty()
            && self.reasoning_open.unwrap_or(view == ReasoningView::Expanded)
    }
}

/// Whether a conversation's messages are in memory.
#[derive(Clone, Debug, PartialEq)]
enum Load {
    /// Known from the index only.
    Summary,
    /// Being read on a worker thread.
    Loading,
    /// `entries` holds every message.
    Loaded,
    /// The file could not be read; shown instead of the messages.
    Failed(String),
}

/// One conversation; saved as a [`Session`] once it has messages.
struct Conversation {
    id: u64,
    session_id: String,
    title: String,
    created: u64,
    updated: u64,
    /// Listed above the others, and kept when the unpinned are deleted.
    pinned: bool,
    /// A story told by a cast, or a chat with one character.
    mode: Mode,
    /// Who a chat is with, from the index, until its cast is read.
    partner: Option<Partner>,
    /// A chat's latest words, or a story's scene, from the index, until its
    /// messages are read.
    preview: String,
    /// Who is in a story's scene, from the index, until its cast is read.
    faces: Vec<Partner>,
    /// Id of the world the story is played in; `None` until Play (or for a
    /// chat, or a plain chat from before worlds).
    world: Option<String>,
    /// The characters taking part, present in the scene or not.
    cast: Vec<CastMember>,
    /// The cast as the system prompt holds it: taken at the first request
    /// and again after each summary (when the cache starts over anyway),
    /// so whoever joins, changes or dies in between rides on the story
    /// state instead of rewriting the prompt and with it every cached
    /// token after it (see `stream::cast_since`). What the user takes out
    /// or rewrites must leave the prompt at once, and so must what a turn
    /// taken back did: see [`Conversation::recast`]. In memory only: a
    /// restart takes it afresh.
    prompt_cast: Option<Vec<CastMember>>,
    /// Names of those the prompt held until a [`Conversation::recast`]. The
    /// model is told they are gone while the turns it reads name them, and
    /// never of someone they do not. In memory only.
    dismissed: Vec<String>,
    /// Who the user plays; `None` until they say.
    player: Option<Player>,
    /// Where the story is now and what it is like, as the model set it.
    scene: String,
    /// Facts the story must not forget, kept by the model's remember tool
    /// and editable by the user.
    memories: Vec<String>,
    /// The user's note: guidance for the whole story.
    note: String,
    /// How boldly and at what length the story is told.
    direction: Direction,
    /// The model the story is told with; empty until it begins (or for a
    /// story from before stories kept one): the app's latest pick serves.
    model: String,
    /// The reasoning effort asked of `model`.
    reasoning: Reasoning,
    /// How many prompts (and their replies) the memory reviews have read.
    reviewed: usize,
    /// The memory review being waited for.
    reviewing: Option<Review>,
    /// Replies in a row that continued on their own after only calling
    /// tools; reset by every prompt.
    auto_rounds: u32,
    /// The next request makes the model describe characters who acted
    /// without being cast with a description.
    repairing: bool,
    load: Load,
    /// Totals from the index, used until the messages are loaded.
    indexed_cost: f64,
    indexed_tokens: u64,
    entries: Vec<Entry>,
    stream: Option<ActiveStream>,
    /// A failed request waiting to be sent again.
    retry: Option<Retry>,
    /// USD billed for failed requests, not yet added to a message.
    carried_cost: f64,
}

impl Conversation {
    fn new(id: u64) -> Self {
        let now = unix_now();
        Self {
            id,
            session_id: new_id(),
            title: String::new(),
            created: now,
            updated: now,
            pinned: false,
            mode: Mode::Story,
            partner: None,
            preview: String::new(),
            faces: Vec::new(),
            world: None,
            cast: Vec::new(),
            prompt_cast: None,
            dismissed: Vec::new(),
            player: None,
            scene: String::new(),
            memories: Vec::new(),
            note: String::new(),
            direction: Direction::default(),
            model: String::new(),
            reasoning: Reasoning::Auto,
            reviewed: 0,
            reviewing: None,
            auto_rounds: 0,
            repairing: false,
            load: Load::Loaded,
            indexed_cost: 0.0,
            indexed_tokens: 0,
            entries: Vec::new(),
            stream: None,
            retry: None,
            carried_cost: 0.0,
        }
    }

    /// A saved session whose messages are read when it is opened.
    fn from_summary(id: u64, summary: SessionSummary) -> Self {
        Self {
            session_id: summary.id,
            title: summary.title,
            created: summary.created,
            updated: summary.updated,
            pinned: summary.pinned,
            mode: summary.mode,
            partner: summary.partner,
            preview: summary.preview,
            faces: summary.faces,
            world: summary.world,
            load: Load::Summary,
            indexed_cost: summary.cost,
            indexed_tokens: summary.tokens,
            ..Self::new(id)
        }
    }

    /// A new conversation that has not begun: no messages, and no player
    /// yet (a story is saved and listed once the user says who they play).
    fn is_fresh(&self) -> bool {
        self.load == Load::Loaded && self.entries.is_empty() && self.player.is_none()
    }

    /// The user changed the cast, or took back turns that did: when the
    /// prompt holds anyone who is gone, or as they no longer are, the next
    /// request writes it afresh, so nothing of them is sent any more.
    fn recast(&mut self) {
        let Some(held) = self.prompt_cast.as_deref() else { return };
        let since = stream::cast_since(Some(held), &self.cast);
        let rewritten = since.changed.iter().any(|m| held.iter().any(|h| h.id == m.id));
        if rewritten || !since.gone.is_empty() {
            let gone: Vec<String> = since.gone.into_iter().map(str::to_owned).collect();
            self.dismissed.retain(|name| !gone.contains(name));
            self.dismissed.extend(gone);
            self.prompt_cast = None;
        }
    }

    /// Who was [dismissed](Conversation::dismissed) and is still named in
    /// the turns, so the model must be told they are gone.
    fn still_named(&self) -> impl Iterator<Item = &str> {
        let named = |name: &str| {
            self.entries
                .iter()
                .map(|e| &e.message)
                .any(|m| m.content.contains(name) || m.tool_calls.iter().any(|made| made.call.arguments.contains(name)))
        };
        let cast = |name: &str| self.cast.iter().any(|m| names::same(&m.name, name));
        self.dismissed.iter().map(String::as_str).filter(move |name| !cast(name) && named(name))
    }

    /// Asks to save it, once it has begun and been read: before that there
    /// is no file to write, or one that would be saved over unread.
    fn save(&self, actions: &mut Vec<Action>) {
        if !self.is_fresh() && self.load == Load::Loaded {
            actions.push(Action::SaveSession(self.to_session()));
        }
    }

    /// Snapshot for saving; the empty placeholder of a pending reply is skipped.
    fn to_session(&self) -> Session {
        debug_assert_eq!(self.load, Load::Loaded, "saving would drop unloaded messages");
        Session {
            version: Session::VERSION,
            id: self.session_id.clone(),
            title: self.title.clone(),
            created: self.created,
            updated: self.updated,
            pinned: self.pinned,
            mode: self.mode,
            world: self.world.clone(),
            cast: self.cast.clone(),
            player: self.player.clone(),
            scene: self.scene.clone(),
            memories: self.memories.clone(),
            note: self.note.clone(),
            direction: self.direction,
            model: self.model.clone(),
            effort: if self.model.is_empty() { String::new() } else { self.reasoning.key().to_owned() },
            reviewed: self.reviewed,
            messages: self
                .entries
                .iter()
                .filter(|e| !e.message.content.is_empty() || !e.message.tool_calls.is_empty())
                .map(|e| e.message.clone())
                .collect(),
        }
    }

    /// What the story cost, the replies swiped away included.
    fn cost(&self) -> f64 {
        if self.load == Load::Loaded {
            self.entries.iter().map(|e| e.message.total_cost()).sum()
        } else {
            self.indexed_cost
        }
    }

    /// Tokens billed for the story, the replies swiped away included.
    fn tokens(&self) -> u64 {
        if self.load == Load::Loaded {
            self.entries.iter().map(|e| e.message.total_tokens()).fold(0, u64::saturating_add)
        } else {
            self.indexed_tokens
        }
    }

    /// Streaming or waiting to retry.
    fn busy(&self) -> bool {
        self.stream.is_some() || self.retry.is_some()
    }

    /// Whether the user can write in it: a story or chat whose player is
    /// known, or one (or an older chat) that already has messages.
    fn playable(&self) -> bool {
        !self.entries.is_empty() || (self.roleplay() && self.player.is_some())
    }

    /// A new story or chat that still needs to know who the user plays.
    fn needs_player(&self) -> bool {
        self.roleplay() && self.player.is_none() && self.is_fresh()
    }

    /// A chat with one character, who answers in plain text.
    fn is_chat(&self) -> bool {
        self.mode == Mode::Chat
    }

    /// A story told by its cast through tools: played in a world.
    fn is_story(&self) -> bool {
        self.mode == Mode::Story && self.world.is_some()
    }

    /// Told through characters, a story's cast or a chat's partner: their
    /// replies and the user's messages show as bubbles. Only plain chats
    /// from before worlds are not.
    fn roleplay(&self) -> bool {
        self.is_chat() || self.world.is_some()
    }

    /// Who a chat is with; `None` for a story (or before its cast is read).
    fn chat_partner(&self) -> Option<&CastMember> {
        if self.is_chat() { self.cast.first() } else { None }
    }

    /// Who a chat is with, as the sidebar shows them: from its cast once
    /// read, from the index before.
    fn face(&self) -> Option<Partner> {
        match self.chat_partner() {
            Some(m) => Some(m.face()),
            None if self.is_chat() => self.partner.clone(),
            None => None,
        }
    }
}

/// A position in the open conversation: entry, document (0 reasoning,
/// 1 content), text piece and byte.
type SelPos = (usize, usize, usize, usize);

/// One row of a drop-down menu.
#[derive(Default)]
struct MenuItem {
    label: String,
    /// Faint, on the right.
    detail: String,
    /// Ticked.
    selected: bool,
    /// Its portrait's file name; empty for none.
    image: String,
    /// More text a search finds it by (tags, an id).
    search: String,
    /// What it is about (a record's description), under it in a picker.
    summary: String,
    /// Starred in the library.
    favorite: bool,
    /// A person's colour, as `#rrggbb`; empty for one from their name.
    color: String,
    /// An icon before its label.
    glyph: Option<char>,
}

impl MenuItem {
    /// A plain row.
    fn new(label: &str, detail: &str) -> Self {
        Self { label: label.to_owned(), detail: detail.to_owned(), ..Self::default() }
    }

    /// A library record's row: its portrait and name, the comment that
    /// tells it apart (or its tags) and what it is about, searched with its
    /// tags and description too.
    fn record(record: &Record) -> Self {
        let tags = record.tags.join(", ");
        let detail = if record.comment.is_empty() { tags.as_str() } else { record.comment.as_str() };
        let summary = summary(&record.name, &record.description).unwrap_or_default();
        Self {
            image: record.portrait.clone(),
            search: format!("{} {tags} {summary}", record.comment),
            summary,
            favorite: record.favorite,
            color: record.color.clone(),
            ..Self::new(&record.name, detail)
        }
    }
}

/// State of the chat screen.
pub struct Chat {
    conversations: Vec<Conversation>,
    current: u64,
    next_id: u64,
    page: Page,
    /// The settings are open, over whatever page is showing.
    settings_open: bool,
    settings: SettingsView,
    composer: Editor,
    /// Composer layout and text origin from the last frame, for keyboard
    /// navigation and mouse hit-testing.
    composer_layout: Option<(TextLayout, (f32, f32))>,
    composer_scroll: f32,
    /// Dragging a selection in the composer.
    selecting: bool,
    /// Text being composed by an input method, and its caret.
    preedit: Option<(String, Option<(usize, usize)>)>,
    /// The story whose title is being typed in the header, and the field.
    title_edit: Option<(u64, Editor)>,
    /// Composer caret rectangle, for placing the input method's window.
    caret_rect: Option<Rect>,
    models: Vec<Model>,
    /// Why the model list could not be loaded, while it could not.
    models_error: Option<String>,
    model: String,
    /// Model for work beside the story; `None` uses `model`.
    utility_model: Option<String>,
    reasoning: Reasoning,
    reasoning_view: ReasoningView,
    /// How stories are laid out and lit.
    look: Look,
    /// Tokens of a story sent before it is summarised, when the user
    /// picked how many (see `stream::compact_limit`).
    memory_span: Option<u64>,
    menu: Option<Menu>,
    /// Where the open menu was drawn last frame; blocks hover beneath it.
    menu_rect: Option<Rect>,
    menu_scroll: f32,
    /// Problems to tell the user about, newest last.
    notices: Vec<Notice>,
    /// Where the notices were drawn last frame; they block what is beneath.
    notices_rect: Option<Rect>,
    /// The slash command Enter runs, among those matching.
    command_pick: usize,
    /// Composer text the command menu was closed for; it stays closed
    /// until the text changes.
    command_dismissed: Option<String>,
    scroll: f32,
    scroll_target: f32,
    stick_to_bottom: bool,
    /// Scroll offset when the scrollbar was grabbed, while it is dragged.
    bar_drag: Option<f32>,
    /// Message selection: anchor and focus.
    selection: Option<(SelPos, SelPos)>,
    /// Dragging a message selection.
    dragging: bool,
    sidebar_scroll: crate::ui::Scroll,
    /// What was just copied (entry, code block or whole message) and when.
    copied: Option<(u64, Option<usize>, f32)>,
    spotlight: Option<Spotlight>,
    /// The character dialog (who the user plays, or a cast member to
    /// edit, create or generate), for one conversation.
    character_form: Option<dialog::CharacterForm>,
    /// Replies being edited, in one conversation.
    turn_edit: Option<turns::TurnEdit>,
    /// A session to copy or export once it is read.
    pending: Option<(u64, Pending)>,
    /// Where the button or sidebar row whose menu is open was drawn: the
    /// menu hangs from it.
    menu_anchor: Rect,
    /// What is typed to search the open menu, when it is searched.
    menu_query: Editor,
    /// The row of the searched menu Enter picks.
    menu_pick: usize,
    /// The search or the arrows were used: the picked row shows.
    menu_keyed: bool,
    /// Scroll the open menu to the picked row.
    menu_follow: bool,
    /// The menu drawn last frame, to start a newly opened one afresh.
    menu_seen: Option<Menu>,
    /// The library character Play was pressed for, to cast in the world
    /// picked from [`Menu::PlayIn`].
    play_character: String,
    /// The AI writing the user's next message into the composer.
    impersonation: Option<impersonate::Impersonation>,
    /// What the user could do next, as the AI last suggested it.
    ideas: Option<steer::Ideas>,
    /// What the next request is made of, while its panel is open.
    context: Option<context::Context>,
    /// The worlds, characters and personas pages.
    library: LibraryView,
    /// The user showed (`true`) or hid the cast panel; `None` shows it
    /// whenever there is room beside the story.
    cast_open: Option<bool>,
    /// How far the cast panel is scrolled, and how tall its content was.
    cast_scroll: f32,
    cast_content_h: f32,
    /// How far Home is scrolled, in a window too low for all of it.
    home_scroll: crate::ui::Scroll,
    /// The pages shown before this one, to go back to, and after.
    history: History,
}

impl Chat {
    /// The chat screen with the saved `sessions` (newest first) in the
    /// sidebar and a fresh conversation open.
    #[must_use]
    pub fn new(model: Option<String>, reasoning: Reasoning, sessions: Vec<SessionSummary>) -> Self {
        let mut chat = Self {
            conversations: Vec::new(),
            current: 0,
            next_id: 1,
            page: Page::Chat,
            settings_open: false,
            settings: SettingsView::default(),
            composer: Editor::default(),
            composer_layout: None,
            composer_scroll: 0.0,
            selecting: false,
            preedit: None,
            title_edit: None,
            caret_rect: None,
            models: Vec::new(),
            models_error: None,
            model: model.unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
            utility_model: None,
            reasoning,
            reasoning_view: ReasoningView::default(),
            look: Look::default(),
            memory_span: None,
            menu: None,
            menu_rect: None,
            menu_scroll: 0.0,
            notices: Vec::new(),
            notices_rect: None,
            command_pick: 0,
            command_dismissed: None,
            scroll: 0.0,
            scroll_target: 0.0,
            stick_to_bottom: true,
            bar_drag: None,
            selection: None,
            dragging: false,
            sidebar_scroll: crate::ui::Scroll::default(),
            copied: None,
            library: LibraryView::default(),
            character_form: None,
            turn_edit: None,
            pending: None,
            menu_anchor: Rect::default(),
            menu_query: Editor::restricted(120, |c| !c.is_control()),
            menu_pick: 0,
            menu_keyed: false,
            menu_follow: false,
            menu_seen: None,
            play_character: String::new(),
            impersonation: None,
            ideas: None,
            context: None,
            spotlight: None,
            history: History::default(),
            cast_open: None,
            cast_scroll: 0.0,
            cast_content_h: 0.0,
            home_scroll: crate::ui::Scroll::default(),
        };
        for summary in sessions {
            let id = chat.next_id();
            chat.conversations.push(Conversation::from_summary(id, summary));
        }
        chat.new_conversation();
        chat
    }

    /// Whether the provider offers `model` (or lists none to tell).
    fn offered(&self, model: &str) -> bool {
        self.models.is_empty() || self.models.iter().any(|m| m.id == model)
    }

    /// The model story `id` is told with and the effort asked of it: its
    /// own, or the latest pick for a story without one (or whose model the
    /// provider no longer offers). An effort the model does not take is
    /// its default.
    fn story_model(&self, id: u64) -> (&str, Reasoning) {
        let (model, reasoning) = self
            .conversations
            .iter()
            .find(|c| c.id == id && !c.model.is_empty() && self.offered(&c.model))
            .map_or((self.model.as_str(), self.reasoning), |c| (c.model.as_str(), c.reasoning));
        (model, usable(&self.models, model, reasoning))
    }

    /// The model and effort a request of story `id` names, `None` for the
    /// model's default effort.
    fn request_model(&self, id: u64) -> (String, Option<&'static str>) {
        let (model, reasoning) = self.story_model(id);
        (model.to_owned(), Some(reasoning).filter(|r| *r != Reasoning::Auto).map(Reasoning::key))
    }

    /// The model (and effort) for work beside story `id`: memory reviews
    /// and character generation. The background model, when one is set and
    /// still offered, at its default effort; the story's otherwise.
    fn side_model(&self, id: u64) -> (String, Option<&'static str>) {
        match self.utility_model.as_deref().filter(|model| self.offered(model)) {
            Some(model) => (model.to_owned(), None),
            None => self.request_model(id),
        }
    }

    /// The model (and effort) that summarises story `id`: the background
    /// one only if its context window is as large as the story model's,
    /// since it reads what no longer fits that.
    fn summary_model(&self, id: u64) -> (String, Option<&'static str>) {
        let (model, reasoning) = self.side_model(id);
        let story = self.request_model(id);
        let window = |id: &str| self.models.iter().find(|m| m.id == id).map_or(0, |m| m.context_window);
        if model != story.0 && window(&model) < window(&story.0) { story } else { (model, reasoning) }
    }

    /// Tells the open story with `model` at `reasoning`, which become the
    /// latest pick: what stories without a model of their own use.
    fn set_story_model(&mut self, model: String, reasoning: Reasoning, actions: &mut Vec<Action>) {
        if model != self.model {
            self.model.clone_from(&model);
            actions.push(Action::SelectModel(model.clone()));
        }
        if reasoning != self.reasoning {
            self.reasoning = reasoning;
            actions.push(Action::SetReasoning(reasoning));
        }
        let conversation = self.current();
        (conversation.model, conversation.reasoning) = (model, reasoning);
    }

    /// Sets the model for work beside the story; `None` uses the story's.
    pub fn set_utility_model(&mut self, model: Option<String>) {
        self.utility_model = model;
    }

    /// Tells the settings page which provider is saved.
    pub fn set_provider(&mut self, provider: Provider) {
        self.settings.set_provider(provider);
    }

    /// What an update job came to, or how far a download is.
    pub fn update_report(&mut self, report: openrp_core::update::Report) {
        self.settings.update_report(report);
    }

    /// The downloaded version could not be moved in: nothing changed.
    pub fn update_failed(&mut self, why: String) {
        self.settings.update_failed(why);
    }

    /// Tells the user about a problem, with a way to the data folder when
    /// it can help.
    pub fn notify(&mut self, text: String, folder: bool) {
        self.notices.retain(|n| n.text != text);
        self.notices.push(Notice::new(text, folder));
        // A few at most: the oldest go first.
        if self.notices.len() > 3 {
            self.notices.remove(0);
        }
    }

    /// The model list could not be loaded; the app tries again.
    pub fn models_failed(&mut self, error: String) {
        self.models_error = Some(error);
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn current(&mut self) -> &mut Conversation {
        let current = self.current;
        self.conversations.iter_mut().find(|c| c.id == current).expect("the current conversation always exists")
    }

    /// The conversation shown, to read from.
    fn open_conversation(&self) -> Option<&Conversation> {
        self.conversations.iter().find(|c| c.id == self.current)
    }

    /// Lists `session` first, as read, and saves it: how a copy or an
    /// imported story joins the others. Returns its conversation.
    fn adopt(&mut self, session: Session, actions: &mut Vec<Action>) -> u64 {
        let id = self.next_id();
        let mut conversation = Conversation::from_summary(id, session.summary());
        conversation.load = Load::Loading;
        self.conversations.insert(0, conversation);
        self.session_loaded(id, Ok(session.clone()), actions);
        actions.push(Action::SaveSession(session));
        id
    }

    fn find(&mut self, id: u64) -> Option<&mut Conversation> {
        self.conversations.iter_mut().find(|c| c.id == id)
    }

    fn select(&mut self, id: u64) {
        // What the AI writes for the user goes to the composer of its story only.
        if id != self.current {
            self.stop_impersonating();
        }
        self.current = id;
        self.page = Page::Chat;
        self.menu = None;
        self.selection = None;
        // At its latest message at once, wherever that is: scrolling there
        // would fly past the whole story.
        self.scroll = f32::MAX;
        self.scroll_target = f32::MAX;
        self.stick_to_bottom = true;
    }

    /// Selects a saved conversation, requesting its messages if needed.
    fn open(&mut self, id: u64, actions: &mut Vec<Action>) {
        self.select(id);
        let conversation = self.current();
        if conversation.load == Load::Summary {
            conversation.load = Load::Loading;
            actions.push(Action::LoadSession { conversation: id, session: conversation.session_id.clone() });
        }
    }

    /// Shows the home screen: a new conversation, which becomes a chat or a
    /// story from there.
    fn go_home(&mut self) {
        (self.menu, self.settings_open) = (None, false);
        self.new_conversation();
    }

    /// Opens an empty conversation in no world, reusing an empty one.
    fn new_conversation(&mut self) {
        // An unbegun one is replaced: the new story is listed first once begun.
        let id = match self.conversations.iter().position(Conversation::is_fresh) {
            Some(index) => self.conversations.remove(index).id,
            None => self.next_id(),
        };
        self.conversations.insert(0, Conversation::new(id));
        self.select(id);
    }

    /// Removes a conversation and its saved session.
    fn delete_conversation(&mut self, id: u64, actions: &mut Vec<Action>) {
        self.delete_conversations(|c| c.id == id, actions);
    }

    /// Removes every conversation `doomed` picks, stopping their replies,
    /// and their saved sessions, in one write. Returns how many went.
    fn delete_conversations(&mut self, doomed: impl Fn(&Conversation) -> bool, actions: &mut Vec<Action>) -> usize {
        let (gone, kept): (Vec<Conversation>, Vec<Conversation>) =
            std::mem::take(&mut self.conversations).into_iter().partition(|c| doomed(c));
        self.conversations = kept;
        if gone.is_empty() {
            return 0;
        }
        let mut ids = Vec::with_capacity(gone.len());
        for conversation in &gone {
            if let Some(stream) = &conversation.stream {
                stream.cancel.store(true, Ordering::Relaxed);
            }
            // One never begun was never saved.
            if !conversation.is_fresh() {
                ids.push(conversation.session_id.clone());
            }
        }
        if !ids.is_empty() {
            actions.push(Action::DeleteSessions(ids));
        }
        if gone.iter().any(|c| c.id == self.current) {
            self.new_conversation();
        }
        gone.len()
    }

    /// Deletes every saved chat and story, or only the unpinned ones when
    /// `keep_pinned`. Returns how many went.
    fn purge(&mut self, keep_pinned: bool, actions: &mut Vec<Action>) -> usize {
        self.delete_conversations(|c| !c.is_fresh() && (!keep_pinned || !c.pinned), actions)
    }

    /// Pins conversation `id` above the others, or unpins it.
    pub(super) fn toggle_pin(&mut self, id: u64, actions: &mut Vec<Action>) {
        let Some(conversation) = self.find(id).filter(|c| !c.is_fresh()) else { return };
        conversation.pinned = !conversation.pinned;
        actions.push(Action::PinSession(conversation.session_id.clone(), conversation.pinned));
    }

    /// The saved stories of the world open on the worlds page, newest first.
    fn world_stories(&self) -> Vec<Story> {
        let Some(world) = self.library.open_world() else {
            return Vec::new();
        };
        let mut stories: Vec<Story> = self
            .conversations
            .iter()
            .filter(|c| c.world.as_deref() == Some(world) && !c.is_fresh())
            .map(|c| Story { id: c.id, title: c.title.clone(), updated: c.updated })
            .collect();
        stories.sort_by_key(|s| std::cmp::Reverse(s.updated));
        stories
    }

    /// Deletes every story played in `world` (which was just deleted).
    fn delete_world_stories(&mut self, world: &str, actions: &mut Vec<Action>) {
        let doomed: Vec<u64> =
            self.conversations.iter().filter(|c| c.world.as_deref() == Some(world)).map(|c| c.id).collect();
        for id in doomed {
            self.delete_conversation(id, actions);
        }
    }

    /// Slash commands the composer text completes to, unless the user
    /// closed their menu for this text.
    fn commands(&self) -> Vec<Command> {
        let text = self.composer.text();
        if self.page != Page::Chat || self.command_dismissed.as_deref() == Some(text) {
            return Vec::new();
        }
        // Only a chat's character carries on a reply; only a story has
        // room for someone new, and only one begun can be steered.
        let open = self.open_conversation();
        let (chat, begun) = open.map_or((false, false), |c| (c.is_chat(), c.roleplay() && !c.entries.is_empty()));
        let fits = |c: &Command| match c {
            Command::Continue => chat,
            Command::Arrive => begun && !chat,
            Command::Go | Command::Skip | Command::Twist | Command::Ideas => begun,
            _ => true,
        };
        Command::matching(text).into_iter().filter(fits).collect()
    }

    /// Opens the command menu while commands match and closes it otherwise.
    fn sync_command_menu(&mut self) {
        let open = !self.commands().is_empty();
        match self.menu {
            None if open => {
                self.menu = Some(Menu::Commands);
                self.command_pick = 0;
                self.menu_scroll = 0.0;
            }
            Some(Menu::Commands) if !open => self.menu = None,
            _ => {}
        }
    }

    /// Closes the open menu; the command menu stays closed for this text.
    fn close_menu(&mut self) {
        if self.menu == Some(Menu::Commands) {
            self.command_dismissed = Some(self.composer.text().to_owned());
        }
        self.menu = None;
    }

    /// Runs a slash command, taking it out of the composer.
    fn run_command(&mut self, command: Command, actions: &mut Vec<Action>) {
        self.composer.take();
        self.command_dismissed = None;
        self.menu = None;
        self.apply_command(command, actions);
    }

    /// Does what `command` says, leaving what is typed alone.
    fn apply_command(&mut self, command: Command, actions: &mut Vec<Action>) {
        let current = self.current;
        match command {
            Command::Go | Command::Skip | Command::Twist | Command::Arrive => self.steer(command, actions),
            Command::Ideas => self.ask_ideas(actions),
            Command::Roll => self.type_roll(),
            Command::Clear => self.clear(actions),
            Command::Note => self.edit_direction(),
            Command::Memory => self.edit_memories(),
            Command::Memorize => self.review_memories(current, true, actions),
            Command::Duplicate => self.duplicate(current, false, actions),
            Command::Frame => self.duplicate(current, true, actions),
            Command::Impersonate => self.impersonate(actions),
            Command::Continue => self.extend(actions),
        }
    }

    /// Copies conversation `id` into a new story and opens it: exactly,
    /// every message, memory and the scene included (its replies are not
    /// billed again), or as a `frame`: the world, player, cast and the user's
    /// direction, but nothing that happened ([`start_over`]). A session not
    /// read yet is read first, and copied once it is.
    pub(super) fn duplicate(&mut self, id: u64, frame: bool, actions: &mut Vec<Action>) {
        let Some(source) = self.read_first(id, Pending::Duplicate(frame), actions) else { return };
        let mut session = source.to_session();
        let now = unix_now();
        (session.id, session.created, session.updated, session.pinned) = (new_id(), now, now, false);
        if frame {
            start_over(&mut session);
        } else {
            as_copy(&mut session);
        }
        let copy = self.adopt(session, actions);
        self.select(copy);
        if frame {
            self.greet(actions);
        }
    }

    /// Conversation `id`, once its messages are in memory: one only listed
    /// is read first, and `then` waits for it. `None` meanwhile, and for
    /// one that could not be read or was never begun.
    fn read_first(&mut self, id: u64, then: Pending, actions: &mut Vec<Action>) -> Option<&Conversation> {
        let source = self.conversations.iter_mut().find(|c| c.id == id)?;
        match source.load {
            Load::Summary | Load::Loading => {
                if source.load == Load::Summary {
                    source.load = Load::Loading;
                    actions.push(Action::LoadSession { conversation: id, session: source.session_id.clone() });
                }
                self.pending = Some((id, then));
                None
            }
            Load::Failed(_) => None,
            Load::Loaded if source.is_fresh() => None,
            Load::Loaded => Some(source),
        }
    }

    /// Asks where to save conversation `id` and saves it there: as a
    /// readable transcript when `text`, otherwise as a story file, which
    /// holds all of it (its world and portraits too) and imports again.
    pub(super) fn export(&mut self, id: u64, text: bool, actions: &mut Vec<Action>) {
        let Some(conversation) = self.read_first(id, Pending::Export(text), actions) else { return };
        let session = conversation.to_session();
        let world = session.world.as_deref().and_then(|w| self.library.get(Kind::World, w)).map(Record::world);
        actions.push(Action::ExportStory { session, world, text });
    }

    /// Story files were read (their portraits copied in): each becomes a
    /// story here, and the last is opened. A world the library lacks comes
    /// with its story; one it has is left as it is, since it may have been
    /// edited since. A story that is here already comes in as a copy, whose
    /// replies are not billed twice. `errors` tell of the files that could
    /// not be read.
    pub fn stories_imported(&mut self, stories: Vec<StoryFile>, errors: Vec<String>, actions: &mut Vec<Action>) {
        let mut opened = None;
        for StoryFile { mut session, world } in stories {
            match (world, session.world.as_deref()) {
                (Some(world), _) if self.library.get(Kind::World, &world.id).is_none() => {
                    self.library.add_world(world, actions);
                }
                (None, Some(world)) if self.library.get(Kind::World, world).is_none() => {
                    let name = if session.title.is_empty() { "a story" } else { session.title.as_str() };
                    self.notify(format!("Could not import {name}: its world is not in the file."), false);
                    continue;
                }
                _ => {}
            }
            if self.conversations.iter().any(|c| c.session_id == session.id) {
                session.id = new_id();
                as_copy(&mut session);
            }
            // Listed first, as the story last touched.
            session.updated = unix_now();
            opened = Some(self.adopt(session, actions));
        }
        if let Some(id) = opened {
            self.select(id);
        }
        for error in errors {
            self.notify(error, false);
        }
    }

    /// Deletes the open story (stopping its reply) and starts it over in
    /// the same world, with the same cast, player and direction.
    fn clear(&mut self, actions: &mut Vec<Action>) {
        let conversation = self.current();
        if conversation.entries.is_empty() || conversation.load != Load::Loaded {
            return;
        }
        let (id, mode, world) = (conversation.id, conversation.mode, conversation.world.clone());
        let mut session = conversation.to_session();
        start_over(&mut session);
        let (note, direction) = (conversation.note.clone(), conversation.direction);
        let (model, reasoning) = (conversation.model.clone(), conversation.reasoning);
        self.delete_conversation(id, actions);
        let fresh = self.current();
        fresh.mode = mode;
        fresh.world = world;
        (fresh.cast, fresh.player) = (session.cast, session.player);
        (fresh.note, fresh.direction) = (note, direction);
        (fresh.model, fresh.reasoning) = (model, reasoning);
        // The story begins again at once, so it is saved and listed again.
        if !fresh.is_fresh() {
            actions.push(Action::SaveSession(fresh.to_session()));
        }
        self.greet(actions);
    }

    /// Stores the messages of a session read on a worker thread, and makes
    /// the copy that was waiting for them, if one was.
    pub fn session_loaded(&mut self, conversation: u64, result: Result<Session, Error>, actions: &mut Vec<Action>) {
        let conversation_id = conversation;
        let Some(index) = self.conversations.iter().position(|c| c.id == conversation && c.load == Load::Loading)
        else {
            return;
        };
        let session = match result {
            Ok(session) => session,
            Err(e) => {
                self.conversations[index].load = Load::Failed(format!("This session could not be opened: {e}"));
                return;
            }
        };
        let first = self.next_id;
        self.next_id += session.messages.len() as u64;
        let entries = session.messages.into_iter().zip(first + 1..).map(|(m, id)| Entry::new(id, m)).collect();
        let mut cast = session.cast;
        // Casts saved before members were copies hold only ids: copy the
        // library's character in while it still exists.
        for member in cast.iter_mut().filter(|m| m.name.is_empty()) {
            if let Some(character) = self.library.get(Kind::Character, &member.id) {
                member.name.clone_from(&character.name);
                member.description.clone_from(&character.description);
                member.portrait.clone_from(&character.portrait);
            }
        }
        cast.retain(|m| !m.name.is_empty());
        let conversation = &mut self.conversations[index];
        conversation.entries = entries;
        conversation.mode = session.mode;
        conversation.world = session.world;
        conversation.cast = cast;
        conversation.player = session.player;
        conversation.scene = session.scene;
        conversation.memories = session.memories;
        conversation.note = session.note;
        conversation.direction = session.direction;
        conversation.reasoning = Reasoning::from_key(Some(&session.effort));
        conversation.model = session.model;
        conversation.reviewed = session.reviewed;
        conversation.load = Load::Loaded;
        match self.pending.take_if(|(id, _)| *id == conversation_id) {
            Some((id, Pending::Duplicate(frame))) => self.duplicate(id, frame, actions),
            Some((id, Pending::Export(text))) => self.export(id, text, actions),
            None => {}
        }
    }

    /// Sets how stories are laid out and lit; every message is laid out again.
    pub fn set_look(&mut self, look: Look) {
        self.look = look;
        for entry in self.conversations.iter_mut().flat_map(|c| c.entries.iter_mut()) {
            (entry.doc, entry.laid) = (None, None);
            entry.part_docs.clear();
        }
        self.selection = None;
    }

    /// Sets how many tokens of a story are sent before it is summarised;
    /// `None` for the default.
    pub fn set_memory_span(&mut self, span: Option<u64>) {
        self.memory_span = span;
    }

    /// Sets how replies show reasoning. Blocks the user opened or closed
    /// by hand start following the setting again.
    pub fn set_reasoning_view(&mut self, view: ReasoningView) {
        self.reasoning_view = view;
        for entry in self.conversations.iter_mut().flat_map(|c| c.entries.iter_mut()) {
            entry.reasoning_open = None;
        }
        self.selection = None;
    }

    /// Stores the model list, keeping the selection valid.
    pub fn set_models(&mut self, models: Vec<Model>) {
        self.models_error = None;
        if !models.iter().any(|m| m.id == self.model)
            && let Some(fallback) = fallback_model(&models)
        {
            self.model.clone_from(&fallback.id);
        }
        self.models = models;
    }

    /// Cancels every running stream (the provider is being left).
    pub fn cancel_all(&mut self) {
        self.stop_impersonating();
        for conversation in &mut self.conversations {
            if let Some(stream) = conversation.stream.take() {
                stream.cancel.store(true, Ordering::Relaxed);
            }
            conversation.retry = None;
        }
    }

    /// Usage summed over every conversation with messages.
    fn totals(&self) -> Totals {
        let saved = self.conversations.iter().filter(|c| !c.is_fresh());
        saved.fold(Totals::default(), |t, c| Totals {
            cost: t.cost + c.cost(),
            tokens: t.tokens.saturating_add(c.tokens()),
            sessions: t.sessions + 1,
            pinned: t.pinned + usize::from(c.pinned),
        })
    }

    /// Takes the composer text and starts a reply, if sending is possible.
    fn send(&mut self, actions: &mut Vec<Action>) {
        if self.composer.text().trim().is_empty() || !self.ready() {
            return;
        }
        // What is sent is what the composer holds now.
        self.stop_impersonating();
        let ooc = self.composer.mark();
        let text = tools::with_ooc(&self.composer.take(), ooc);
        // OOC stays on, for all of the next message, until it is pressed off.
        if ooc.is_some() {
            self.composer.set_mark(Some(0));
        }
        self.composer_scroll = 0.0;
        self.post(dice::roll(&text), actions);
    }

    /// Whether the open conversation takes a message now.
    fn ready(&mut self) -> bool {
        let editing = self.turn_edit().is_some();
        let conversation = self.current();
        // Sending into an unloaded session would save it without its history;
        // a story starts with Play, in a world. Replies being edited are
        // saved or cancelled first.
        conversation.load == Load::Loaded && !conversation.busy() && conversation.playable() && !editing
    }

    /// Adds `text` as the user's message to the open conversation and
    /// starts its reply, if that is possible now.
    fn post(&mut self, text: String, actions: &mut Vec<Action>) {
        if !self.ready() {
            return;
        }
        // The model list failed to load: try again now.
        if self.models.is_empty() && self.models_error.is_some() {
            actions.push(Action::LoadModels);
        }
        self.stop_impersonating();
        let latest = (self.model.clone(), self.reasoning);
        let user_id = self.next_id();
        let conversation = self.current();
        conversation.auto_rounds = 0;
        conversation.repairing = false;
        // A story keeps the model it began with until its direction changes it.
        if conversation.model.is_empty() {
            (conversation.model, conversation.reasoning) = latest;
        }
        if conversation.title.is_empty() {
            conversation.title = title_of(&text);
        }
        conversation.entries.push(Entry::new(user_id, StoredMessage::new(Role::User, text)));
        let id = conversation.id;

        // Most recently used conversation moves to the top of the sidebar.
        if let Some(index) = self.conversations.iter().position(|c| c.id == id) {
            let moved = self.conversations.remove(index);
            self.conversations.insert(0, moved);
        }
        self.selection = None;
        self.request_reply(id, actions);
    }

    /// The page showing.
    fn place(&self) -> Place {
        match self.page {
            Page::Chat => Place::Story(self.current),
            Page::Library(kind) => Place::Library(kind, self.library.form_id().map(str::to_owned)),
        }
    }

    /// Tells the history where the user is, when that changed.
    fn track(&mut self) {
        let same = match (self.history.here(), self.page) {
            (Some(Place::Story(id)), Page::Chat) => *id == self.current,
            (Some(Place::Library(was, form)), Page::Library(kind)) => {
                *was == kind && form.as_deref() == self.library.form_id()
            }
            _ => false,
        };
        if !same {
            self.history.visit(self.place());
        }
    }

    /// Closes what is open over the page, topmost first, as Esc does: the
    /// search, a menu, the settings, a title being typed, a dialog, replies
    /// being edited. Returns whether anything was open; with `keep` it
    /// only says so.
    fn dismiss(&mut self, keep: bool) -> bool {
        let story = self.page == Page::Chat;
        if self.spotlight.is_some() {
            self.spotlight = self.spotlight.take().filter(|_| keep);
        } else if self.menu.is_some() {
            if !keep {
                self.close_menu();
            }
        } else if self.settings_open {
            self.settings_open = keep;
        } else if self.title_edit.is_some() {
            self.title_edit = self.title_edit.take().filter(|_| keep);
        } else if story && self.dialog_open() {
            self.character_form = self.character_form.take().filter(|_| keep);
        } else if story && self.turn_edit().is_some() {
            self.turn_edit = self.turn_edit.take().filter(|_| keep);
        } else {
            return false;
        }
        true
    }

    /// Goes back to the page shown before this one, or `forward` again to
    /// the one gone back from: a mouse's side buttons, Alt+Left and
    /// Alt+Right. Back first closes whatever is open over the page, and
    /// forward waits for it to be closed; a story or record deleted since
    /// is passed over.
    pub fn travel(&mut self, forward: bool, actions: &mut Vec<Action>) {
        if self.dismiss(forward) {
            return;
        }
        self.track();
        let mut history = std::mem::take(&mut self.history);
        let place = history.step(forward, |place| match place {
            Place::Story(id) => self.conversations.iter().any(|c| c.id == *id),
            Place::Library(_, None) => true,
            Place::Library(kind, Some(id)) => self.library.has_form(*kind, id),
        });
        self.history = history;
        match place {
            Some(Place::Story(id)) => self.open(id, actions),
            Some(Place::Library(kind, record)) => {
                self.show(Page::Library(kind));
                match record {
                    Some(id) => self.library.open_form(kind, &id),
                    None => self.library.close_form(),
                }
            }
            None => return,
        }
        // Where that led, should the page have changed since it was left.
        self.history.arrive(self.place());
    }

    /// Opens the settings over the page, or closes them.
    fn toggle_settings(&mut self) {
        self.menu = None;
        self.settings_open = !self.settings_open;
    }

    /// Switches the main area to `page`.
    fn show(&mut self, page: Page) {
        (self.menu, self.settings_open) = (None, false);
        if let Page::Library(kind) = page {
            self.library.show(kind);
        }
        self.page = page;
    }

    /// Stores the worlds, characters and personas read from disk.
    pub fn library_loaded(
        &mut self,
        worlds: Vec<openrp_core::World>,
        characters: Vec<openrp_core::Character>,
        personas: Vec<openrp_core::Persona>,
        portraits: openrp_core::Portraits,
    ) {
        self.library.loaded(worlds, characters, personas, portraits);
    }

    /// Character cards were read: they join the library (see
    /// [`LibraryView::imported`]), and files that could not be read are told.
    pub fn cards_imported(
        &mut self,
        characters: Vec<openrp_core::Character>,
        errors: Vec<String>,
        actions: &mut Vec<Action>,
    ) {
        if !characters.is_empty() && self.page != Page::Library(Kind::Character) {
            self.show(Page::Library(Kind::Character));
        }
        self.library.imported(characters, actions);
        for error in errors {
            self.notify(error, false);
        }
    }

    /// A lorebook was read for the library's open form.
    pub fn lore_imported(&mut self, result: Result<Vec<openrp_core::LoreEntry>, String>) {
        self.library.lore_imported(result);
    }

    /// A card or story was exported to `path` (`None`: cancelled): said,
    /// with a way to its folder.
    pub fn exported(&mut self, path: Option<std::path::PathBuf>) {
        if let Some(path) = path {
            let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let text = format!("Exported {name}");
            self.notices.retain(|n| n.text != text);
            self.notices.push(Notice::saved(text, path.parent().map(std::path::Path::to_path_buf)));
        }
    }

    /// The portrait picker closed: for the cast member dialog if it asked,
    /// else for the library's form (see [`LibraryView::portrait_picked`]).
    pub fn portrait_picked(&mut self, result: Result<Option<String>, String>) {
        match self.character_form.as_mut().filter(|f| f.picking) {
            Some(form) => form.portrait_picked(result),
            None => self.library.portrait_picked(result),
        }
    }

    /// Text of the message selection, if any.
    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        if from == to {
            return None;
        }
        let conversation = self.open_conversation()?;
        let mut out = String::new();
        for (index, entry) in conversation.entries.iter().enumerate().take(to.0 + 1).skip(from.0) {
            let first = usize::from(!entry.reasoning_shown(self.reasoning_view));
            let last = entry.part_docs.len() + 1;
            for doc_id in first..=last {
                let Some(doc) = entry.doc_by_id(doc_id) else { continue };
                if (index, doc_id) < (from.0, from.1) || (index, doc_id) > (to.0, to.1) {
                    continue;
                }
                let start = if (index, doc_id) == (from.0, from.1) { (from.2, from.3) } else { (0, 0) };
                let end = if (index, doc_id) == (to.0, to.1) { (to.2, to.3) } else { doc.end() };
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str(&doc.text_between(start, end));
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Text committed by an input method (IME).
    pub fn ime_commit(&mut self, text: &str) {
        self.preedit = None;
        if let Some(spotlight) = &mut self.spotlight {
            spotlight.insert(text);
            return;
        }
        if let Some((_, editor)) = &mut self.title_edit {
            editor.insert(text);
            return;
        }
        if self.menu.is_some_and(Menu::searchable) {
            self.menu_query.insert(text);
            (self.menu_pick, self.menu_keyed, self.menu_scroll) = (0, true, 0.0);
            return;
        }
        if self.settings_open {
            return self.settings.insert(text);
        }
        match self.page {
            Page::Chat => {
                if let Some(form) = self.character_form() {
                    form.insert(text);
                } else if let Some(edit) = self.turn_edit() {
                    edit.fields.insert(text);
                } else {
                    self.composer.insert(text);
                }
            }
            Page::Library(_) => self.library.insert(text),
        }
    }

    /// Text being composed by an input method; empty clears it.
    pub fn ime_preedit(&mut self, text: String, cursor: Option<(usize, usize)>) {
        self.preedit = (!text.is_empty()).then_some((text, cursor));
    }

    /// Where the input method's candidate window should appear.
    #[must_use]
    pub fn ime_area(&self) -> Option<Rect> {
        // A searched menu takes the text, at its top.
        if let Some(area) = self.menu_rect.filter(|_| self.menu.is_some_and(Menu::searchable)) {
            return Some(Rect::new(area.x + 12.0, area.y + 8.0, 2.0, 22.0));
        }
        if self.settings_open {
            return self.settings.caret();
        }
        match self.page {
            Page::Library(_) => self.library.caret(),
            Page::Chat => match (&self.character_form, &self.turn_edit) {
                (Some(form), _) if form.conversation == self.current => form.caret(),
                (_, Some(edit)) if edit.conversation == self.current => edit.fields.caret(),
                _ => self.caret_rect,
            },
        }
    }

    /// Opens Spotlight.
    fn open_spotlight(&mut self) {
        self.menu = None;
        self.spotlight = Some(Spotlight::default());
    }

    /// Content-search results for Spotlight.
    pub fn search_results(&mut self, generation: u64, hits: Vec<openrp_core::SearchHit>) {
        if let Some(spotlight) = &mut self.spotlight {
            spotlight.set_hits(generation, hits);
        }
    }

    /// Applies what the user picked in Spotlight.
    fn apply_pick(&mut self, pick: Pick, actions: &mut Vec<Action>) {
        self.spotlight = None;
        match pick {
            Pick::Settings => (self.menu, self.settings_open) = (None, true),
            Pick::Worlds => self.show(Page::Library(Kind::World)),
            Pick::Characters => self.show(Page::Library(Kind::Character)),
            Pick::Personas => self.show(Page::Library(Kind::Persona)),
            Pick::World(id) => {
                self.show(Page::Library(Kind::World));
                self.library.open_form(Kind::World, &id);
            }
            Pick::Character(id) => {
                self.show(Page::Library(Kind::Character));
                self.library.open_form(Kind::Character, &id);
            }
            Pick::Persona(id) => {
                self.show(Page::Library(Kind::Persona));
                self.library.open_form(Kind::Persona, &id);
            }
            Pick::Play(world) => self.play(world),
            Pick::Chat(character) => self.chat_with(&character, false, actions),
            Pick::Theme(scheme) => actions.push(Action::SetTheme(scheme)),
            Pick::Session(session) => {
                if let Some(id) = self.conversations.iter().find(|c| c.session_id == session).map(|c| c.id) {
                    self.open(id, actions);
                }
            }
            Pick::Model(model) => {
                let reasoning = self.story_model(self.current).1;
                self.set_story_model(model, reasoning, actions);
                let conversation = self.current();
                conversation.save(actions);
            }
        }
    }

    /// Keyboard input.
    pub fn key(&mut self, event: &KeyEvent, mods: ModifiersState, cb: &mut Clipboard, actions: &mut Vec<Action>) {
        let primary = primary(mods);
        // Back and forward between pages, as a mouse's side buttons go.
        if let Some(forward) = travel(&event.logical_key, mods) {
            self.travel(forward, actions);
            return;
        }
        if let Some(spotlight) = &mut self.spotlight {
            match spotlight.key(event, mods, cb) {
                Outcome::Pick(pick) => self.apply_pick(pick, actions),
                Outcome::Close => self.spotlight = None,
                Outcome::Stay => {}
            }
            return;
        }
        // An open searched menu takes what is typed.
        if self.menu_key(event, mods, cb, actions) {
            return;
        }
        // So does the story's title, while it is typed in the header.
        if let Some((_, editor)) = &mut self.title_edit {
            match &event.logical_key {
                Key::Named(NamedKey::Enter) => self.commit_title(actions),
                Key::Named(NamedKey::Escape) => self.title_edit = None,
                _ => _ = edit_key(editor, event, mods, cb),
            }
            return;
        }
        let is = |c: &str, ch: &str| c.eq_ignore_ascii_case(ch);
        let commands = self.commands();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) if self.menu.is_some() => self.close_menu(),
            Key::Named(NamedKey::Escape) if self.settings_open => self.settings_open = false,
            Key::Character(c) if primary && is(c, "k") => self.open_spotlight(),
            Key::Character(c) if primary && is(c, ",") => self.toggle_settings(),
            // Home: a chat with a character, or a story in a world.
            Key::Character(c) if primary && is(c, "n") => self.go_home(),
            _ if self.settings_open => self.settings.key(event, mods, cb, actions),
            _ if matches!(self.page, Page::Library(_)) => {
                if !self.library.key(event, mods, cb, actions) && event.logical_key == Key::Named(NamedKey::Escape) {
                    self.page = Page::Chat;
                }
            }
            // The player form, while open, takes the keys.
            _ if self.character_form.as_ref().is_some_and(|f| f.conversation == self.current) => {
                self.dialog_key(event, mods, cb, actions);
            }
            // So do replies being edited.
            Key::Named(NamedKey::Escape) if self.turn_edit().is_some() => self.turn_edit = None,
            Key::Named(NamedKey::Enter) if primary && self.turn_edit().is_some() => self.save_turn_edit(actions),
            Key::Character(c) if primary && is(c, "s") && self.turn_edit().is_some() => self.save_turn_edit(actions),
            _ if self.turn_edit().is_some() => {
                if let Some(edit) = self.turn_edit() {
                    edit.fields.key(event, mods, cb);
                }
            }
            // Copy a message selection; otherwise the composer handles it.
            key if shortcut(key, mods) == Some(Shortcut::Copy)
                && self.composer.selection().is_empty()
                && self.selection.is_some() =>
            {
                if let Some(text) = self.selected_text() {
                    cb.copy(&text);
                }
            }
            // Enter runs the picked slash command, Tab completes it.
            Key::Named(key @ (NamedKey::Enter | NamedKey::Tab)) if !commands.is_empty() && !mods.shift_key() => {
                let command = commands[self.command_pick.min(commands.len() - 1)];
                if *key == NamedKey::Enter {
                    self.run_command(command, actions);
                } else {
                    self.composer.take();
                    self.composer.insert(&format!("/{}", command.name()));
                }
            }
            Key::Named(key @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) if !commands.is_empty() => {
                let step = if *key == NamedKey::ArrowUp { commands.len() - 1 } else { 1 };
                self.command_pick = (self.command_pick.min(commands.len() - 1) + step) % commands.len();
            }
            // With nothing typed, the arrows swipe the last reply.
            Key::Named(key @ (NamedKey::ArrowLeft | NamedKey::ArrowRight))
                if self.composer.text().is_empty() && self.preedit.is_none() && !mods.shift_key() =>
            {
                self.swipe_key(*key == NamedKey::ArrowRight, actions);
            }
            // The story's first and latest lines, from the keyboard.
            Key::Named(NamedKey::Home) if primary => {
                (self.scroll_target, self.stick_to_bottom) = (0.0, false);
            }
            Key::Named(NamedKey::End) if primary => self.stick_to_bottom = true,
            Key::Named(NamedKey::Enter) if mods.shift_key() => self.composer.insert("\n"),
            Key::Named(NamedKey::Enter) => self.send(actions),
            Key::Named(NamedKey::Escape) if self.selection.is_some() => self.selection = None,
            Key::Named(NamedKey::Escape) => self.stop(actions),
            Key::Named(key @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) => {
                if let Some((layout, _)) = &self.composer_layout {
                    move_line(&mut self.composer, layout, *key == NamedKey::ArrowUp, mods.shift_key());
                }
            }
            _ => {
                if edit_key(&mut self.composer, event, mods, cb) {
                    self.selection = None;
                }
            }
        }
    }

    /// Draws the screen.
    pub fn draw(&mut self, p: &mut Painter, ui: &mut Ui, view: Rect, scheme: Scheme, actions: &mut Vec<Action>) {
        // Under the title bar, the sidebar and the cast panel sit on the
        // window; the page floats between them on a rounded canvas.
        let top = theme::TITLE_HEIGHT;
        let sidebar = Rect::new(0.0, top, theme::SIDEBAR_WIDTH, view.h - top);
        let area = Rect::new(sidebar.w, top, view.w - sidebar.w, view.h - top);
        let docked = match self.page {
            Page::Chat => self.cast_panel(area).filter(|(_, docked)| *docked).map(|(rect, _)| rect),
            Page::Library(_) => None,
        };
        let main = canvas(area, docked);
        // A title being typed is kept once its story is left.
        let leaves = |id: u64| id != self.current || self.page != Page::Chat || self.settings_open;
        if self.title_edit.as_ref().is_some_and(|(id, _)| leaves(*id)) {
            self.commit_title(actions);
        }
        // Where the user is now is a step to go back over once they leave.
        self.track();
        // An open list took Page Up and Down for its picked row.
        if self.spotlight.is_some() || self.menu.is_some() {
            ui.page = 0.0;
        }
        p.rect(view, p.theme.panel, 0.0);
        // The brand, where a title would be: on macOS the traffic lights sit there.
        if crate::titlebar::CUSTOM {
            let mid = (top * 0.5).round() + 1.0;
            crate::ui::logo(p, Rect::new(theme::GAP + 6.0, mid - 9.0, 18.0, 18.0));
            p.label("OpenRP", theme::LABEL, theme::GAP + 32.0, mid - 9.0, p.theme.text_muted);
        }
        // The canvas, lifted a little off the window.
        let lifted = Rect::new(main.x, main.y + 2.0, main.w, main.h);
        p.shadow(lifted, fade(p.theme.shadow, 0.35), theme::CANVAS_RADIUS, 18.0);
        p.bordered(main, p.theme.bg, theme::CANVAS_RADIUS, 1.0, p.theme.border);
        if self.page == Page::Chat {
            self.draw_backdrop(p, ui, main);
        }

        // Overlays are drawn last, on top. Spotlight and the settings block
        // everything beneath them; an open menu blocks its own area (rect
        // from last frame).
        self.sync_command_menu();
        let spotlight = self.spotlight.is_some();
        // Settings opened by this frame's click must not take that click for one outside them.
        let settings_were_open = self.settings_open;
        let modal = spotlight || self.settings_open;
        if self.page == Page::Chat {
            self.sync_character_form();
        }
        // A dialog over the story (editing someone, the direction, the
        // memories) covers the whole window, as the settings do; a new
        // story's form is the page itself.
        let dialog = self.page == Page::Chat && self.character_form.is_some() && !self.current().needs_player();
        if self.menu != Some(Menu::Context) {
            // Measured anew each time it opens.
            self.context = None;
        }
        // What the dialog's own controls may not take: an open menu or notice.
        let beneath = if modal {
            Some(view)
        } else if self.menu.is_some() {
            self.menu_rect
        } else {
            self.notices_rect
        };
        ui.blocker = if dialog { Some(view) } else { beneath };
        self.draw_sidebar(p, ui, sidebar, actions);
        let toolbar = match self.page {
            Page::Library(kind) => {
                let stories = self.world_stories();
                match self.library.draw(p, ui, main, kind, &stories, actions) {
                    Some(LibraryEvent::Play(world)) => self.play(world),
                    Some(LibraryEvent::Chat(character)) => self.chat_with(&character, false, actions),
                    Some(LibraryEvent::PlayCharacter(id, anchor)) => {
                        self.play_character = id;
                        self.toggle_menu_at(Menu::PlayIn, anchor);
                    }
                    Some(LibraryEvent::FormMenu(anchor)) => self.toggle_menu_at(Menu::Record, anchor),
                    Some(LibraryEvent::Open(id)) => self.open(id, actions),
                    Some(LibraryEvent::Generate(idea)) => self.generate_for_library(idea, actions),
                    None => {}
                }
                [Rect::default(); 2]
            }
            Page::Chat => {
                let covered = ui.blocker;
                // The cast panel beside the story, or floating over it.
                let panel = self.cast_panel(area);
                let floating = panel.filter(|(_, docked)| !docked).map(|(rect, _)| rect);
                if ui.blocker.is_none() {
                    ui.blocker = floating;
                }
                if self.draw_header(p, ui, main, panel.is_some(), actions) {
                    self.toggle_cast(area);
                }
                let top = main.y + theme::HEADER_HEIGHT;
                let card = if self.current().needs_player() {
                    self.draw_character_form(p, ui, Rect::new(main.x, top, main.w, main.bottom() - top), actions);
                    Rect::default()
                } else {
                    let (composer_top, card) = if self.current().playable() {
                        self.draw_composer(p, ui, main, actions)
                    } else {
                        (main.bottom(), Rect::default())
                    };
                    let messages = Rect::new(main.x, top, main.w, composer_top - top - 12.0);
                    self.draw_messages(p, ui, messages, actions);
                    card
                };
                ui.blocker = covered;
                let member_menu = panel.map_or_default(|panel| self.draw_cast_panel(p, ui, panel, actions));
                [card, member_menu]
            }
        };
        frame(p, main);
        if dialog {
            ui.blocker = beneath;
            self.draw_character_form(p, ui, view, actions);
        }
        if self.settings_open {
            ui.blocker = if spotlight { Some(view) } else { self.menu_rect.filter(|_| self.menu.is_some()) };
            let totals = self.totals();
            let busy = self.conversations.iter().any(Conversation::busy);
            let utility =
                self.utility_model.as_deref().map_or("Same as the story", |id| model_name(&self.models, id)).to_owned();
            let (anchor, left, purge) = self.settings.draw(
                p,
                ui,
                view,
                scheme,
                (self.reasoning_view, self.look),
                (&utility, self.memory_span),
                totals,
                busy,
                actions,
            );
            if let Some(purge) = purge {
                let gone = self.purge(purge == Purge::Unpinned, actions);
                self.settings.purged(gone);
            }
            if let Some(anchor) = anchor {
                self.toggle_menu_at(Menu::UtilityModel, anchor);
            } else if left && settings_were_open && self.menu.is_none() {
                self.settings_open = false;
            }
        }
        if !spotlight {
            ui.blocker = None;
        }
        self.draw_open_menu(p, ui, toolbar, actions);
        if !spotlight {
            self.draw_notices(p, ui, main, actions);
        }
        if let Some(spotlight) = &mut self.spotlight {
            ui.blocker = None;
            // A chat is found by who it is with, as a story is by its world.
            let partners: Vec<(u64, String, String)> = self
                .conversations
                .iter()
                .filter_map(|c| c.face().map(|p| (c.id, format!("Chat with {}", p.name), p.name)))
                .collect();
            let context = crate::spotlight::Context {
                sessions: self
                    .conversations
                    .iter()
                    .filter(|c| !c.is_fresh())
                    .map(|c| {
                        let partner = partners.iter().find(|(id, ..)| *id == c.id);
                        let world = match partner {
                            Some((_, _, name)) => name.as_str(),
                            None => c
                                .world
                                .as_deref()
                                .and_then(|w| self.library.get(Kind::World, w))
                                .map_or("", |w| w.name.as_str()),
                        };
                        let title = match partner {
                            Some((_, untitled, _)) if c.title.is_empty() => untitled.as_str(),
                            _ => c.title.as_str(),
                        };
                        crate::spotlight::SessionRef { id: &c.session_id, title, world, updated: c.updated }
                    })
                    .collect(),
                worlds: self.library.list(Kind::World),
                characters: self.library.list(Kind::Character),
                personas: self.library.list(Kind::Persona),
                models: &self.models,
                model: &self.model,
                scheme,
            };
            match spotlight.draw(p, ui, view, &context, actions) {
                Outcome::Pick(pick) => self.apply_pick(pick, actions),
                Outcome::Close => self.spotlight = None,
                Outcome::Stay => {}
            }
        }
    }

    /// Opens `menu` at the top of its list, or closes it when it is open.
    fn toggle_menu(&mut self, menu: Menu) {
        self.menu = if self.menu == Some(menu) { None } else { Some(menu) };
        self.menu_scroll = 0.0;
    }

    /// Toggles `menu`, which hangs from `anchor`: the button or row clicked.
    fn toggle_menu_at(&mut self, menu: Menu, anchor: Rect) {
        self.toggle_menu(menu);
        self.menu_anchor = anchor;
    }

    /// Whether the open conversation is still being read from disk.
    #[must_use]
    pub fn opening(&self) -> bool {
        self.page == Page::Chat && self.open_conversation().is_some_and(|c| c.load == Load::Loading)
    }

    /// Draws the picture of the open story's world behind it, across the top
    /// of the canvas `main` and sinking into the page: only one the user
    /// gave it, and nothing where there is none.
    fn draw_backdrop(&self, p: &mut Painter, ui: &mut Ui, main: Rect) {
        if self.look.backdrop == Backdrop::Plain {
            return;
        }
        let told = |c: &&Conversation| c.is_story() && !c.needs_player() && !c.entries.is_empty();
        let world = self.open_conversation().filter(told).and_then(|c| c.world.as_deref());
        let picture = world.and_then(|w| self.library.get(Kind::World, w)).and_then(|w| self.library.picture(w));
        let Some(path) = picture else { return };
        // Inside the canvas's outline, its top corners rounded like the canvas.
        let (w, h) = crate::paint::BACKDROP;
        let sky = Rect::new(main.x + 1.0, main.y + 1.0, main.w - 2.0, (main.w - 2.0) * h as f32 / w as f32);
        let saved = p.push_clip(Rect::new(sky.x, sky.y, sky.w, sky.h.min(main.h - 2.0)));
        let seen = ui.appear(crate::ui::id(("backdrop", &path)));
        p.backdrop(&path, sky, theme::CANVAS_RADIUS - 1.0, seen, Self::column(main));
        p.set_clip(saved);
    }

    /// Title bar of the chat area: session title, cost and, in a story, the
    /// Cast button (`cast_open` while the panel shows). Returns whether the Cast button was clicked.
    fn draw_header(
        &mut self,
        p: &mut Painter,
        ui: &mut Ui,
        main: Rect,
        cast_open: bool,
        actions: &mut Vec<Action>,
    ) -> bool {
        let t = p.theme;
        let bar = Rect::new(main.x, main.y, main.w, theme::HEADER_HEIGHT);
        let conversation = self.current();
        let (tokens, cost) = (conversation.tokens(), conversation.cost());
        let (world, title) = (conversation.world.clone(), conversation.title.clone());
        let partner = conversation.face();
        let world = world.map(|id| self.library.get(Kind::World, &id));
        // A chat is named after who it is with, a story after its world.
        let world = match partner {
            Some(partner) => Some(partner.name),
            None => world.map(|w| w.map_or("A deleted world".to_owned(), |w| w.name.clone())),
        };

        let mut right = bar.right() - 12.0;
        let mut toggled = false;
        if let Some((button, clicked)) = self.draw_cast_button(p, ui, (bar, right), cast_open) {
            right = button.x - 16.0;
            toggled = clicked;
        } else if let Some(start) = self.draw_chat_actions(p, ui, (bar, right), actions) {
            right = start - 12.0;
        } else {
            right -= 4.0;
        }
        if tokens > 0 {
            // Providers rarely list prices: the cost shows once there is one.
            let spent = if cost > 0.0 {
                format!("{} tokens  ·  {}", group_digits(tokens), format_cost(cost))
            } else {
                format!("{} tokens", group_digits(tokens))
            };
            let spent = p.layout(&spent, theme::SMALL, None);
            right -= spent.width();
            // It opens what the next request is made of.
            let rect = Rect::new(right - 8.0, bar.y + (bar.h - 26.0) * 0.5, spent.width() + 16.0, 26.0);
            let open = self.menu == Some(Menu::Context);
            let hovered = ui.hovered(rect);
            let hover = ui.anim(id("spent"), hovered || open);
            p.rect(rect, fade(t.hover, hover), theme::RADIUS_SM);
            p.text(&spent, right, bar.y + (bar.h - spent.height()) * 0.5, mix(t.text_faint, t.text, hover));
            if hovered {
                ui.cursor = CursorIcon::Pointer;
                if ui.clicked(rect) {
                    self.toggle_menu_at(Menu::Context, rect);
                }
            }
            if open {
                self.menu_anchor = rect;
            }
            right -= 20.0;
        }
        // The world, then what this story is about: "Panem / The reaping".
        let mut x = bar.x + 20.0;
        // Draws `text` at `x`, cut to `max`; returns where it ends.
        let crumb = |p: &mut Painter, text: &str, x: f32, max: f32, color| {
            let layout = p.line(text, theme::LABEL, max.max(20.0));
            p.text(&layout, x, bar.y + (bar.h - layout.height()) * 0.5, color);
            x + layout.width()
        };
        if let Some(world) = &world {
            x = crumb(p, world, x, (right - x) * 0.4, t.text_muted) + 10.0;
            x = crumb(p, "/", x, 20.0, t.text_faint) + 10.0;
        }
        if world.is_some() || !title.is_empty() {
            self.draw_title(p, ui, (bar, x, right), &title, actions);
        }
        toggled
    }

    /// The story's title in the header `bar`, from `x` to `right`: a click
    /// turns it into a field to type a new one in, which Enter or a click
    /// elsewhere keeps and Esc drops.
    fn draw_title(
        &mut self,
        p: &mut Painter,
        ui: &mut Ui,
        (bar, x, right): (Rect, f32, f32),
        title: &str,
        actions: &mut Vec<Action>,
    ) {
        let t = p.theme;
        let mid = bar.y + bar.h * 0.5;
        let current = self.current;
        let Some((_, editor)) = self.title_edit.as_mut().filter(|(id, _)| *id == current) else {
            // A chat is named by its first message; before it, it is new.
            let untitled = if self.current().is_chat() { "New chat" } else { "Untitled" };
            let shown = if title.is_empty() { untitled } else { title };
            let layout = p.line(shown, theme::LABEL, (right - x).max(20.0));
            let rect = Rect::new(x - 8.0, mid - 15.0, layout.width() + 16.0, 30.0);
            let hovered = ui.hovered(rect);
            let hover = ui.anim(id("story-title"), hovered);
            p.rect(rect, fade(t.hover, hover), theme::RADIUS_SM);
            p.text(&layout, x, mid - layout.height() * 0.5, if title.is_empty() { t.text_faint } else { t.text });
            if hovered {
                ui.cursor = CursorIcon::Text;
                if ui.clicked(rect) {
                    let mut editor = Editor::restricted(TITLE_CHARS, |c| !c.is_control()).filled(title);
                    editor.select_all();
                    self.title_edit = Some((current, editor));
                    ui.last_edit = ui.time;
                }
            }
            return;
        };
        let layout = p.layout(editor.text(), theme::LABEL, None);
        let width = (layout.width() + 40.0).clamp(180.0, (right - x + 8.0).max(180.0));
        let field = Rect::new(x - 8.0, mid - 15.0, width, 30.0);
        p.bordered(field, t.surface, theme::RADIUS_SM, 1.0, t.border_focus);
        let origin = (x, mid - layout.height() * 0.5);
        let saved = p.push_clip(Rect::new(field.x + 2.0, field.y, field.w - 4.0, field.h));
        let selection = editor.selection();
        for (x0, x1, y) in layout.selection_spans(selection.start, selection.end, false) {
            p.rect(Rect::new(origin.0 + x0, origin.1 + y, x1 - x0, layout.line_height()), t.selection, 2.0);
        }
        if editor.text().is_empty() {
            p.label("Name this story", theme::LABEL, origin.0, origin.1, t.text_faint);
        } else {
            p.text(&layout, origin.0, origin.1, t.text);
        }
        if ui.caret_visible() && selection.is_empty() {
            let (cx, cy) = layout.caret(editor.cursor());
            p.rect(Rect::new(origin.0 + cx - 1.0, origin.1 + cy + 3.0, 2.0, layout.line_height() - 6.0), t.accent, 0.0);
        }
        p.set_clip(saved);
        if ui.hovered(field) {
            ui.cursor = CursorIcon::Text;
        }
        if ui.pressed && field.contains(ui.mouse) {
            editor.set_cursor(layout.hit(ui.mouse.0 - origin.0, 0.0), ui.mods.shift_key());
            if ui.clicks == 2 {
                editor.select_word();
            }
            ui.last_edit = ui.time;
        } else if ui.pressed {
            self.commit_title(actions);
        }
    }

    /// Keeps the title typed in the header, with its spaces tidied; saved
    /// at once for a story already saved.
    fn commit_title(&mut self, actions: &mut Vec<Action>) {
        let Some((id, editor)) = self.title_edit.take() else { return };
        let title = editor.text().split_whitespace().collect::<Vec<_>>().join(" ");
        let Some(conversation) = self.find(id) else { return };
        if conversation.title == title {
            return;
        }
        conversation.title = title;
        conversation.save(actions);
    }

    /// Column holding messages and the composer inside `main`.
    fn column(main: Rect) -> (f32, f32) {
        let width = theme::COLUMN_WIDTH.min(main.w - 64.0);
        (main.x + ((main.w - width) * 0.5).round(), width)
    }
}

/// The canvas the page floats on in `area` (the window right of the
/// sidebar, below the title bar): inset from the window's edges, and
/// reaching up to a `docked` cast panel, which keeps its own margin.
fn canvas(area: Rect, docked: Option<Rect>) -> Rect {
    let right = docked.map_or(area.right() - theme::GAP, |panel| panel.x);
    Rect::new(area.x, area.y, right - area.x, area.h - theme::GAP)
}

/// Rounds the canvas's corners again over whatever was drawn into them.
fn frame(p: &mut Painter, canvas: Rect) {
    let window = p.theme.panel;
    let r = theme::CANVAS_RADIUS;
    for (left, top) in [(true, true), (false, true), (true, false), (false, false)] {
        // The corner's square, and a box twice its size whose curve is the canvas's.
        let corner = Rect::new(
            if left { canvas.x } else { canvas.right() - r },
            if top { canvas.y } else { canvas.bottom() - r },
            r,
            r,
        );
        let curve = (if left { corner.x } else { corner.x - r }, if top { corner.y } else { corner.y - r });
        // Inside the square, a ring of the window's colour whose inner edge
        // is that curve: only what lies outside it is painted.
        let saved = p.push_clip(corner);
        p.bordered(Rect::new(curve.0 - r, curve.1 - r, 4.0 * r, 4.0 * r), [0.0; 4], 2.0 * r, r, window);
        p.set_clip(saved);
    }
}

/// What the button that opens a story's memories says: how many there
/// are, and `…` while a review goes over them.
fn memories_label(count: usize, reviewing: bool) -> String {
    let updating = if reviewing { " …" } else { "" };
    if count == 0 { format!("Memories{updating}") } else { format!("Memories · {count}{updating}") }
}

/// Takes `session` back to how it began, for a new story with the same
/// setup: nothing that happened in it may reach the model again. Of its
/// messages, memories and scene nothing is left, nor of former names and
/// thoughts, which the app shows nowhere or barely. The cast is as it was
/// before the model changed it, unless the user did since: with the names
/// and descriptions they had, and with those back who died or left for
/// good. Those the story itself brought in stay, as they were first
/// described, except the ones it also took out.
// ponytail: what a deleted turn, or a story from before changes were kept,
// did to a description stays in it; asking the library would undo the user's
// own edits too.
fn start_over(session: &mut Session) {
    let cast = &mut session.cast;
    let changes = || session.messages.iter().filter_map(|m| m.change.as_ref());
    let introduced = |id: &str| changes().flat_map(|c| &c.cast).any(|(before, m)| before.is_none() && m.id == id);
    for change in changes().rev() {
        for (before, after) in change.cast.iter().rev() {
            let Some(before) = before else { continue };
            let Some(member) = cast.iter_mut().find(|m| m.id == after.id) else { continue };
            if member.name == after.name {
                member.name.clone_from(&before.name);
            }
            // Someone who only spoke was described later: that stays.
            if member.description == after.description && !before.description.trim().is_empty() {
                member.description.clone_from(&before.description);
            }
            if member.present == after.present {
                member.present = before.present;
            }
        }
        for (index, member) in &change.removed {
            let back = cast.iter().any(|m| m.id == member.id || names::same(&m.name, &member.name));
            if !back && !introduced(&member.id) {
                cast.insert((*index).min(cast.len()), member.clone());
            }
        }
    }
    for member in cast {
        member.aliases.clear();
        member.mind.clear();
    }
    session.player.iter_mut().for_each(|p| p.aliases.clear());
    // Named by its first prompt, like any new story.
    session.title.clear();
    session.messages.clear();
    session.memories.clear();
    session.scene.clear();
    session.reviewed = 0;
}

/// Marks `session` as a copy of a story kept here: named so, and unbilled.
fn as_copy(session: &mut Session) {
    session.pinned = false;
    if !session.title.is_empty() {
        session.title.push_str(" (copy)");
    }
    session.messages.iter_mut().for_each(unbilled);
}

/// Clears what `message` and the replies swiped away under it cost: a
/// copy of a story was paid for once, with the original.
fn unbilled(message: &mut StoredMessage) {
    message.cost = 0.0;
    message.swipes.iter_mut().flatten().for_each(unbilled);
}

/// Display name of a model id.
fn model_name<'a>(models: &'a [Model], id: &'a str) -> &'a str {
    models.iter().find(|m| m.id == id && !m.name.is_empty()).map_or(id, |m| m.name.as_str())
}

/// What `usage` cost on the model `id`: nothing when it is not listed.
fn cost_of(models: &[Model], id: &str, usage: Usage) -> f64 {
    models.iter().find(|m| m.id == id).map_or(0.0, |m| m.cost(usage))
}

/// A model's prices, e.g. `$2 / $10`; empty when the server sent none.
fn price(model: &Model) -> String {
    if model.input_cost_per_million > 0.0 || model.output_cost_per_million > 0.0 {
        format!("${} / ${}", model.input_cost_per_million, model.output_cost_per_million)
    } else {
        String::new()
    }
}

/// Caption for a finished reply, e.g. `Claude Sonnet 5.5 · 1,204 tokens · $0.0031`.
fn usage_caption(model: &str, usage: Usage, cost: f64) -> String {
    let tokens = usage.total();
    match (tokens, cost > 0.0) {
        (0, _) => model.to_owned(),
        (_, true) => format!("{model}  ·  {} tokens  ·  {}", group_digits(tokens), format_cost(cost)),
        (_, false) => format!("{model}  ·  {} tokens", group_digits(tokens)),
    }
}

/// Compact age of a timestamp: `now`, `5m`, `3h`, `2d`, `6w`, `1y`.
pub(crate) fn ago(now: u64, then: u64) -> String {
    let secs = now.saturating_sub(then);
    match secs {
        0..60 => "now".to_owned(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        86_400..604_800 => format!("{}d", secs / 86_400),
        604_800..31_536_000 => format!("{}w", secs / 604_800),
        _ => format!("{}y", secs / 31_536_000),
    }
}

/// `1234567` -> `1,234,567`.
pub fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A USD amount with enough precision to be meaningful for tiny requests.
pub fn format_cost(usd: f64) -> String {
    if usd <= 0.0 {
        "$0.00".to_owned()
    } else if usd < 0.0001 {
        "<$0.0001".to_owned()
    } else if usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

#[cfg(test)]
mod tests {
    use openrp_core::{Completion, InputItem, StreamEvent, ToolCall};

    use super::stream::input_items;
    use super::*;

    #[test]
    fn captions() {
        assert_eq!(group_digits(7), "7");
        assert_eq!(group_digits(1_234), "1,234");
        assert_eq!(group_digits(1_234_567), "1,234,567");
        assert_eq!(format_cost(0.0), "$0.00");
        assert_eq!(format_cost(0.000_01), "<$0.0001");
        assert_eq!(format_cost(0.003_14), "$0.0031");
        assert_eq!(format_cost(1.5), "$1.50");
        let usage = Usage::new(1_000, 204);
        assert_eq!(usage_caption("M", usage, 0.0031), "M  ·  1,204 tokens  ·  $0.0031");
        assert_eq!(usage_caption("M", usage, 0.0), "M  ·  1,204 tokens");
        assert_eq!(usage_caption("M", Usage::default(), 1.0), "M");
    }

    #[test]
    fn ages() {
        assert_eq!(ago(100, 100), "now");
        assert_eq!(ago(100, 200), "now", "clock skew must not underflow");
        assert_eq!(ago(3_600 + 59, 0), "1h");
        assert_eq!(ago(86_400 * 3, 0), "3d");
        assert_eq!(ago(604_800 * 5, 0), "5w");
        assert_eq!(ago(31_536_000 * 2, 0), "2y");
    }

    #[test]
    fn reasoning_keys() {
        for r in Reasoning::ALL {
            assert_eq!(Reasoning::from_key(Some(r.key())), r);
        }
        assert_eq!(Reasoning::from_key(Some("bogus")), Reasoning::Auto);
    }

    #[test]
    fn reasoning_follows_the_model() {
        let model = |levels: &[&str]| Model {
            id: "m".into(),
            name: String::new(),
            input_cost_per_million: 0.0,
            output_cost_per_million: 0.0,
            cache_read_cost_per_million: None,
            cache_write_cost_per_million: None,
            context_window: 0,
            reasoning_levels: levels.iter().map(|l| (*l).to_owned()).collect(),
            supported_parameters: Vec::new(),
        };
        let claude = model(&["low", "medium", "high", "xhigh", "max"]);
        assert_eq!(Reasoning::choices(Some(&claude))[..2], [Reasoning::Auto, Reasoning::Low]);
        assert_eq!(Reasoning::choices(Some(&model(&[]))), [Reasoning::Auto], "a model that cannot reason");
        assert_eq!(Reasoning::choices(None).len(), Reasoning::ALL.len());

        let mut chat = Chat::new(Some("m".into()), Reasoning::Off, Vec::new());
        let id = chat.current;
        assert_eq!(chat.story_model(id).1, Reasoning::Off, "unknown models keep the choice");
        chat.set_models(vec![claude]);
        assert_eq!(chat.story_model(id).1, Reasoning::Auto, "Off is not a level this model accepts");
        chat.reasoning = Reasoning::Max;
        assert_eq!(chat.story_model(id).1, Reasoning::Max);
        // A story's own model and effort win, while the provider offers it.
        (chat.current().model, chat.current().reasoning) = ("m".into(), Reasoning::Low);
        assert_eq!(chat.story_model(id), ("m", Reasoning::Low));
        chat.current().model = "gone".into();
        assert_eq!(chat.story_model(id), ("m", Reasoning::Max), "one no longer offered: the latest pick");
    }

    #[test]
    fn reasoning_visibility_follows_the_setting() {
        for v in ReasoningView::ALL {
            assert_eq!(ReasoningView::from_key(Some(v.key())), v);
        }
        assert_eq!(ReasoningView::from_key(None), ReasoningView::Collapsed);

        let mut message = StoredMessage::new(Role::Assistant, "42".into());
        message.reasoning = "6 × 7".into();
        let mut entry = Entry::new(1, message);
        assert!(!entry.reasoning_shown(ReasoningView::Collapsed));
        assert!(entry.reasoning_shown(ReasoningView::Expanded));
        entry.reasoning_open = Some(true);
        assert!(entry.reasoning_shown(ReasoningView::Collapsed), "a click overrides the setting");
        assert!(!entry.reasoning_shown(ReasoningView::Hidden), "hidden always wins");
    }

    #[test]
    fn only_reasoning_replies_record_thinking_time() {
        let mut chat = new_chat();
        for reasoning in ["", "thought"] {
            chat.composer.insert("hi");
            let mut actions = Vec::new();
            chat.send(&mut actions);
            let Some(Action::Send(job)) = actions.pop() else { panic!("no send") };
            if let Some(stream) = &mut chat.current().stream {
                stream.started -= std::time::Duration::from_secs(3);
            }
            chat.stream_event(job.conversation, job.stream, StreamEvent::Reasoning(reasoning.into()));
            chat.stream_event(
                job.conversation,
                job.stream,
                StreamEvent::ToolCallStarted { index: 0, name: tools::SPEAK.into() },
            );
            finish_saying(&mut chat, &job, "answer", Completion::default());
            let ms = chat.current().entries.last().map(|e| e.message.reasoning_ms);
            assert_eq!(ms.is_some_and(|ms| ms >= 3000), !reasoning.is_empty(), "reasoning {reasoning:?}");
        }
    }

    #[test]
    fn creativity_sets_a_temperature_where_the_model_takes_one() {
        let mut chat = new_chat();
        assert_eq!(start(&mut chat, "Hi.").temperature, None, "balanced leaves the model's own");
        chat.stop(&mut Vec::new());
        chat.current().direction.creativity = openrp_core::Creativity::Wild;
        assert!(start(&mut chat, "Again.").temperature.is_some_and(|t| t > 1.0));
        chat.stop(&mut Vec::new());
        // A model whose server lists what it takes, without a temperature, gets none.
        let strict = Model { id: chat.model.clone(), supported_parameters: vec!["tools".into()], ..Model::default() };
        chat.models = vec![strict];
        assert_eq!(start(&mut chat, "Once more.").temperature, None);
    }

    #[test]
    fn titles_are_typed_in_place() {
        let mut chat = new_chat();
        let job = start(&mut chat, "Hello there.");
        finish_saying(&mut chat, &job, "Hi.", Completion::default());
        let id = chat.current;
        let typed = |text: &str| {
            let mut editor = Editor::default();
            editor.insert(text);
            Some((id, editor))
        };
        chat.title_edit = typed("  The   long night ");
        let mut actions = Vec::new();
        chat.commit_title(&mut actions);
        assert_eq!(chat.current().title, "The long night", "spaces tidied");
        assert!(matches!(&actions[..], [Action::SaveSession(s)] if s.title == "The long night"), "saved at once");
        assert!(chat.title_edit.is_none());

        chat.title_edit = typed("The long night");
        let mut actions = Vec::new();
        chat.commit_title(&mut actions);
        assert!(actions.is_empty(), "unchanged, nothing to save");
    }

    #[test]
    fn a_new_provider_falls_back_to_a_model_that_chats() {
        let model = |id: &str| Model { id: id.into(), ..Model::default() };
        let mut chat = Chat::new(Some("gone".into()), Reasoning::Auto, Vec::new());
        let google = [
            "models/embedding-001",
            "models/gemini-2.5-flash-preview-tts",
            "models/gemini-3-pro-preview",
            "models/gemini-2.5-flash",
        ];
        chat.set_models(google.map(model).to_vec());
        assert_eq!(chat.model, "models/gemini-2.5-flash", "a stable chat model, not the first listed");
        chat.model = "gone".into();
        chat.set_models(vec![model("models/embedding-001"), model("models/gemini-3-pro-preview")]);
        assert_eq!(chat.model, "models/gemini-3-pro-preview", "a preview over one that cannot chat");
        chat.set_models(vec![model(DEFAULT_MODEL), model("models/gemini-3-pro-preview")]);
        assert_eq!(chat.model, "models/gemini-3-pro-preview", "still offered: kept");
        chat.model = "gone".into();
        chat.set_models(vec![model("x"), model(DEFAULT_MODEL)]);
        assert_eq!(chat.model, DEFAULT_MODEL);
    }

    #[test]
    fn sessions_round_trip_through_the_screen() {
        let mut reply = StoredMessage::new(Role::Assistant, "hello".into());
        reply.cost = 0.5;
        reply.usage = Usage::new(3, 4);
        let session = Session {
            version: Session::VERSION,
            id: "abc".into(),
            title: "Hi".into(),
            created: 1,
            updated: 2,
            pinned: true,
            mode: Mode::Story,
            world: None,
            cast: Vec::new(),
            player: None,
            scene: String::new(),
            memories: vec!["A fact.".into()],
            note: "Keep it light.".into(),
            direction: Direction::default(),
            model: "m1".into(),
            effort: "high".into(),
            reviewed: 0,
            messages: vec![StoredMessage::new(Role::User, "hi".into()), reply],
        };
        let mut chat = Chat::new(None, Reasoning::Auto, vec![session.summary()]);
        // The saved session plus a fresh, unsaved conversation.
        assert_eq!(chat.conversations.len(), 2);
        // Totals come from the index without loading any messages.
        let totals = chat.totals();
        assert_eq!((totals.sessions, totals.tokens), (1, 7));

        let id = chat.conversations.iter().find(|c| c.session_id == "abc").map(|c| c.id).unwrap();
        assert_eq!(chat.story_model(id), (DEFAULT_MODEL, Reasoning::Auto), "the latest pick until it is read");
        let mut actions = Vec::new();
        chat.open(id, &mut actions);
        assert!(matches!(&actions[..], [Action::LoadSession { session, .. }] if session == "abc"));

        // Sending must wait for the history, or saving would drop it.
        chat.composer.insert("more");
        let mut actions = Vec::new();
        chat.send(&mut actions);
        assert!(actions.is_empty());

        chat.session_loaded(id, Ok(session.clone()), &mut Vec::new());
        assert_eq!(chat.current().to_session(), session);
        assert_eq!(chat.request_model(id), ("m1".to_owned(), Some("high")), "a story keeps its own model");
        chat.send(&mut actions);
        assert!(matches!(&actions[..], [Action::SaveSession(saved), Action::Send(_)] if saved.messages.len() == 3));
    }

    #[test]
    fn ooc_stays_on_after_sending() {
        let mut chat = new_chat();
        chat.composer.insert("I knock.");
        chat.composer.set_mark(Some(chat.composer.cursor()));
        start(&mut chat, " Make it tense.");
        let entries = &chat.current().entries;
        let sent = entries.iter().rev().find(|e| e.message.role == Role::User).map(|e| e.message.content.clone());
        assert_eq!(sent.as_deref(), Some("I knock.\n/ooc Make it tense."));
        assert_eq!(chat.composer.mark(), Some(0), "the next message is all out of character");

        let mut chat = new_chat();
        start(&mut chat, "I knock.");
        assert_eq!(chat.composer.mark(), None, "off stays off");

        // With text selected, OOC makes an aside of it and stays off.
        chat.composer.insert("I knock slowly twice.");
        chat.composer.set_cursor(7, false);
        chat.composer.set_cursor(14, true);
        chat.toggle_ooc();
        assert_eq!((chat.composer.text(), chat.composer.mark()), ("I knock (slowly) twice.", None));
        chat.composer.set_cursor(2, false);
        chat.composer.set_cursor(4, true);
        chat.toggle_ooc();
        assert_eq!(chat.composer.text(), "I (kn)ock (slowly) twice.", "set apart from the word before it");
        assert_eq!(tools::asides(chat.composer.text()).len(), 2);
        // Picked spaces are nothing to set apart: the mark goes on instead.
        chat.composer.set_cursor(1, false);
        chat.composer.set_cursor(2, true);
        chat.toggle_ooc();
        assert_eq!((chat.composer.text(), chat.composer.mark()), ("I (kn)ock (slowly) twice.", Some(2)));
    }

    #[test]
    fn a_story_keeps_the_model_it_began_with() {
        let mut chat = new_chat();
        (chat.model, chat.reasoning) = ("a".into(), Reasoning::High);
        let id = chat.current;
        let job = start(&mut chat, "I knock.");
        assert_eq!((job.model.as_str(), job.reasoning), ("a", Some("high")));
        // Another story picks another model: this one stays as it was.
        (chat.model, chat.reasoning) = ("b".into(), Reasoning::Auto);
        assert_eq!(chat.request_model(id), ("a".to_owned(), Some("high")));
        let saved = chat.current().to_session();
        assert_eq!((saved.model.as_str(), saved.effort.as_str()), ("a", "high"));
    }

    #[test]
    fn stories_import_with_their_world() {
        let mut chat = new_chat();
        let world = openrp_core::World { id: "w9".into(), name: "Ard".into(), ..openrp_core::World::default() };
        let mut reply = StoredMessage::new(Role::Assistant, "Hello.".into());
        reply.cost = 0.5;
        let session = Session {
            version: Session::VERSION,
            id: "s9".into(),
            title: "The Lantern".into(),
            world: Some("w9".into()),
            player: Some(Player { name: "Gale".into(), ..Player::default() }),
            messages: vec![StoredMessage::new(Role::User, "Hi.".into()), reply],
            ..Session::default()
        };
        let story = StoryFile { session: session.clone(), world: Some(world) };
        let mut actions = Vec::new();
        chat.stories_imported(vec![story.clone()], vec!["Could not import x: broken".into()], &mut actions);
        assert!(matches!(&actions[..], [Action::SaveWorld(w), Action::SaveSession(s)] if w.id == "w9" && s.id == "s9"));
        assert_eq!(chat.library.get(Kind::World, "w9").map(|w| w.name.as_str()), Some("Ard"));
        let current = chat.current();
        assert_eq!((current.title.as_str(), current.entries.len(), &current.load), ("The Lantern", 2, &Load::Loaded));
        assert!((current.cost() - 0.5).abs() < 1e-9, "a story from elsewhere keeps what it cost");
        assert_eq!(chat.notices.len(), 1, "a file that could not be read is told");

        // Again: the world is here already, and the story comes in as a copy.
        actions.clear();
        chat.stories_imported(vec![story], Vec::new(), &mut actions);
        let [Action::SaveSession(copy)] = &actions[..] else { panic!("only the story is saved") };
        assert!(copy.id != "s9" && copy.title == "The Lantern (copy)" && copy.messages[1].cost == 0.0);
        assert_eq!(chat.conversations.iter().filter(|c| c.world.as_deref() == Some("w9")).count(), 2);

        // Without its world, in the file or here, a story cannot be told.
        let lost = Session { id: "s10".into(), world: Some("nowhere".into()), ..session };
        actions.clear();
        chat.stories_imported(vec![StoryFile { session: lost, world: None }], Vec::new(), &mut actions);
        assert!(actions.is_empty() && chat.notices.len() == 2);
    }

    fn new_chat() -> Chat {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.play("w".into());
        chat.current().player = Some(Player { name: "Gale".into(), ..Player::default() });
        chat
    }

    /// Sends `prompt` and returns the request.
    fn start(chat: &mut Chat, prompt: &str) -> SendJob {
        chat.composer.insert(prompt);
        let mut actions = Vec::new();
        chat.send(&mut actions);
        next_send(actions).expect("a request")
    }

    /// Completes `job` with `completion` and returns what the chat asked for.
    fn finish(chat: &mut Chat, job: &SendJob, completion: Completion) -> Vec<Action> {
        chat.stream_event(job.conversation, job.stream, StreamEvent::Completed(completion));
        let mut actions = Vec::new();
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut actions);
        actions
    }

    /// A story reply saying `text`: a speak call by Rue, introduced in it
    /// (once she is cast, that changes nothing).
    fn said(text: &str) -> ToolCall {
        let rue = serde_json::json!({ "name": "Rue", "description": "A girl." });
        let arguments =
            serde_json::json!({ "introduce": [rue], "messages": [{ "character": "Rue", "text": text }] }).to_string();
        ToolCall { call_id: format!("said-{text}"), name: tools::SPEAK.into(), arguments, extra: String::new() }
    }

    /// Completes `job` with `text` said and `completion`'s other fields.
    fn finish_saying(chat: &mut Chat, job: &SendJob, text: &str, completion: Completion) -> Vec<Action> {
        finish(chat, job, Completion { tool_calls: vec![said(text)], ..completion })
    }

    fn next_send(actions: Vec<Action>) -> Option<SendJob> {
        actions.into_iter().find_map(|a| if let Action::Send(job) = a { Some(job) } else { None })
    }

    #[test]
    fn failed_requests_retry_then_give_up() {
        use std::time::Instant;
        let mut chat = new_chat();
        let mut job = start(&mut chat, "hi");
        for attempt in 1..=stream::MAX_RETRIES {
            chat.stream_event(job.conversation, job.stream, StreamEvent::Text("partial".into()));
            let error = Error::Response { code: Some("server_error".into()), message: "boom".into() };
            chat.stream_end(job.conversation, job.stream, Err(error), &mut Vec::new());
            let c = chat.current();
            assert_eq!(c.retry.as_ref().map(|r| r.attempt), Some(attempt));
            assert_eq!(c.entries.len(), 1, "the partial reply is dropped");
            assert!(c.busy() && !c.resumable());
            let mut actions = Vec::new();
            chat.tick(Instant::now(), &mut actions);
            assert!(actions.is_empty(), "not due yet");
            chat.tick(chat.next_deadline().unwrap(), &mut actions);
            job = next_send(actions).expect("retried");
        }
        let error = Error::Response { code: Some("server_error".into()), message: "boom".into() };
        chat.stream_end(job.conversation, job.stream, Err(error), &mut Vec::new());
        let c = chat.current();
        assert!(c.retry.is_none() && c.entries.last().is_some_and(|e| e.message.failed && e.message.content == "boom"));
        assert!(c.resumable(), "Continue tries again by hand");
        let id = c.id;
        let mut actions = Vec::new();
        chat.resume(id, &mut actions);
        let job = next_send(actions).expect("continued");

        // Final errors are shown at once.
        let error = Error::Response { code: Some("invalid_request_error".into()), message: "bad".into() };
        chat.stream_end(job.conversation, job.stream, Err(error), &mut Vec::new());
        assert!(chat.current().retry.is_none() && !chat.current().busy());
    }

    #[test]
    fn replies_in_plain_text_are_tried_once_more() {
        let mut chat = new_chat();
        let job = start(&mut chat, "hi");
        // A model that ignores the tools and narrates instead.
        chat.stream_event(job.conversation, job.stream, StreamEvent::Text("Once upon a time…".into()));
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut Vec::new());
        assert_eq!(chat.current().retry.as_ref().map(|r| r.attempt), Some(1), "one more try");
        let mut actions = Vec::new();
        chat.tick(chat.next_deadline().unwrap(), &mut actions);
        let job = next_send(actions).expect("tried again");
        chat.stream_event(job.conversation, job.stream, StreamEvent::Text("More prose.".into()));
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut Vec::new());
        let c = chat.current();
        assert!(c.retry.is_none(), "not retried for minutes");
        assert!(c.entries.last().is_some_and(|e| e.message.failed && e.message.content.contains("plain text")));
    }

    #[test]
    fn slow_memory_reviews_are_given_up() {
        let mut chat = new_chat();
        let mut review = None;
        for turn in 1..=8 {
            let job = start(&mut chat, &format!("turn {turn}"));
            let actions = finish_saying(&mut chat, &job, "Go on.", Completion::default());
            review = review.or(actions
                .into_iter()
                .find_map(|a| if let Action::ReviewMemories(job) = a { Some(job) } else { None }));
        }
        let review = review.expect("a review");
        assert_eq!(chat.current().reviewed, 8);
        chat.tick(std::time::Instant::now() + std::time::Duration::from_secs(3600), &mut Vec::new());
        let c = chat.current();
        assert!(review.cancel.load(Ordering::Relaxed) && c.reviewing.is_none());
        assert_eq!(c.reviewed, 0, "its turns are read next time");
        // Its late answer is dropped.
        let remember = ToolCall {
            call_id: "m".into(),
            name: tools::REMEMBER.into(),
            arguments: r#"{"memories":["Late."]}"#.into(),
            extra: String::new(),
        };
        let id = c.id;
        chat.memories_reviewed(id, review.request, Ok((Some(remember), Usage::default())), &mut Vec::new());
        assert!(chat.current().memories.is_empty());

        // Deleting a turn a review read counts it out.
        chat.current().reviewed = 8;
        chat.delete_turn(0, &mut Vec::new());
        assert_eq!(chat.current().reviewed, 7);
    }

    #[test]
    fn silent_streams_are_retried() {
        let mut chat = new_chat();
        let job = start(&mut chat, "hi");
        let mut actions = Vec::new();
        chat.tick(chat.next_deadline().unwrap() + std::time::Duration::from_secs(1), &mut actions);
        assert!(job.cancel.load(Ordering::Relaxed), "the dead stream is abandoned");
        assert_eq!(chat.current().retry.as_ref().map(|r| r.attempt), Some(1));
        // Its late end is ignored.
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut Vec::new());
        assert!(chat.current().retry.is_some());
    }

    #[test]
    fn stopping_keeps_partial_output() {
        let mut chat = new_chat();
        let job = start(&mut chat, "go");
        chat.stream_event(job.conversation, job.stream, StreamEvent::Text("A narrator says.".into()));
        chat.stream_event(
            job.conversation,
            job.stream,
            StreamEvent::ToolCallStarted { index: 0, name: tools::SPEAK.into() },
        );
        let half = r#"{"messages":[{"character":"Gale","text":"half"#;
        chat.stream_event(job.conversation, job.stream, StreamEvent::ToolCallDelta { index: 0, delta: half.into() });
        chat.stop(&mut Vec::new());
        assert!(job.cancel.load(Ordering::Relaxed) && !chat.is_busy());
        let entry = chat.current().entries.last().unwrap();
        assert!(entry.message.content.is_empty(), "a story has no narration");
        assert!(entry.message.tool_calls[0].call.arguments.ends_with(r#""half"}]}"#));
    }

    #[test]
    fn replies_cut_off_say_so() {
        let mut chat = new_chat();
        let job = start(&mut chat, "write it");
        let actions = finish_saying(
            &mut chat,
            &job,
            "Long",
            Completion { incomplete: Some("max_output_tokens".into()), ..Completion::default() },
        );
        assert!(next_send(actions).is_none());
        assert!(
            chat.current().entries.last().is_some_and(|e| e.message.failed && e.message.content.contains("cut off"))
        );
    }

    #[test]
    fn long_conversations_are_summarised() {
        let mut chat = new_chat();
        let job = start(&mut chat, "first");
        // The reply used most of the (default) window.
        finish_saying(&mut chat, &job, "ok", Completion { usage: Usage::new(120_000, 1_000), ..Completion::default() });

        // Rue joins after the prompt was written: it stays as it was, cached,
        // and she rides on the story state until the summary.
        let rue =
            CastMember { id: "rue".into(), name: "Rue".into(), description: "A girl.".into(), ..CastMember::default() };
        chat.current().cast.push(rue);
        let summary = start(&mut chat, "second");
        assert_eq!(summary.instructions, job.instructions, "the prompt is unchanged");
        assert!(summary.history.last().is_some_and(|m| m.role == Role::User && m.content.contains("summary")));
        chat.stream_event(summary.conversation, summary.stream, StreamEvent::Text("They said first.".into()));
        let actions =
            finish(&mut chat, &summary, Completion { usage: Usage::new(121_000, 50), ..Completion::default() });
        let reply = next_send(actions).expect("the reply");
        assert!(reply.instructions.contains("## Rue\n\nA girl."), "the summary's restart writes her into the prompt");
        assert!(!reply.state.as_deref().unwrap_or_default().contains("# Cast since"));
        let items = input_items(&reply.history);
        assert_eq!(items.len(), 2, "the summary, then the new prompt word for word");
        assert!(matches!(&items[0], InputItem::Message { text, .. } if text.contains("They said first.")));
        assert!(matches!(&items[1], InputItem::Message { text, .. } if text == "second"));
        // The history itself is kept for the user.
        assert!(chat.current().entries.len() >= 4);

        // Deleting the turn the summary was made for leaves the summary,
        // and nothing owed: no Continue, and the next prompt is not
        // summarised again.
        finish_saying(&mut chat, &reply, "ok", Completion::default());
        let prompt = chat.current().entries.iter().rposition(|e| e.message.role == Role::User).expect("a prompt");
        chat.delete_turn(prompt, &mut Vec::new());
        let c = chat.current();
        assert!(c.entries.last().is_some_and(|e| e.message.compaction), "the summary stays");
        assert!(!c.resumable(), "a summary left last is no reply owed");
        let third = start(&mut chat, "third");
        assert!(third.history.iter().all(|m| !m.content.contains("summary")), "no second summary");
    }

    #[test]
    fn overflowing_requests_compact_and_keep_the_new_prompt() {
        let mut chat = new_chat();
        let job = start(&mut chat, "first");
        finish_saying(&mut chat, &job, "ok", Completion { usage: Usage::new(1_000, 10), ..Completion::default() });

        let job = start(&mut chat, "second");
        let mut actions = Vec::new();
        let overflow = Error::Response { code: Some("context_length_exceeded".into()), message: "too long".into() };
        chat.stream_end(job.conversation, job.stream, Err(overflow), &mut actions);
        let summary = next_send(actions).expect("a summary request");
        assert!(summary.history.iter().all(|m| m.content != "second"), "the new prompt is not summarised");
        chat.stream_event(summary.conversation, summary.stream, StreamEvent::Text("They said first.".into()));
        let reply = next_send(finish(&mut chat, &summary, Completion::default())).expect("the reply");
        let items = input_items(&reply.history);
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[1], InputItem::Message { text, .. } if text == "second"));
    }

    #[test]
    fn replies_keep_streaming_in_the_background() {
        let mut chat = new_chat();
        let first = start(&mut chat, "one");
        chat.play("w".into());
        chat.current().player = Some(Player { name: "Gale".into(), ..Player::default() });
        let second = start(&mut chat, "two");
        assert_ne!(first.conversation, second.conversation);
        assert_eq!(chat.conversations.iter().filter(|c| c.busy()).count(), 2, "both run at once");

        // Events for the chat in the background land in it, not the open one.
        finish_saying(&mut chat, &first, "a", Completion::default());
        finish_saying(&mut chat, &second, "b", Completion::default());
        let reply = |id| {
            let entry = chat.conversations.iter().find(|c| c.id == id).and_then(|c| c.entries.last());
            entry.and_then(|e| e.message.tool_calls.first()).map(|r| r.call.call_id.clone())
        };
        assert_eq!(reply(first.conversation).as_deref(), Some("said-a"));
        assert_eq!(reply(second.conversation).as_deref(), Some("said-b"));
        assert!(!chat.is_busy());
    }

    #[test]
    fn memories_are_kept_and_undone_with_their_reply() {
        let mut chat = new_chat();
        let job = start(&mut chat, "I promise.");
        let remember = ToolCall {
            call_id: "r".into(),
            name: tools::REMEMBER.into(),
            arguments: r#"{"memories":["Gale promised to return."]}"#.into(),
            extra: String::new(),
        };
        let completion = Completion { tool_calls: vec![said("I will."), remember], ..Completion::default() };
        assert!(next_send(finish(&mut chat, &job, completion)).is_none(), "speech ends the turn");
        assert_eq!(chat.current().memories, ["Gale promised to return."]);
        let id = chat.current().id;
        assert!(chat.state(id).unwrap().contains("- Gale promised to return."), "the next reply reads it");
        // Regenerating the turn forgets what it remembered.
        let mut actions = Vec::new();
        chat.regenerate(&mut actions);
        assert!(chat.current().memories.is_empty());
    }

    #[test]
    fn memories_are_reviewed_every_few_prompts() {
        let review_of = |actions: Vec<Action>| {
            actions.into_iter().find_map(|a| if let Action::ReviewMemories(job) = a { Some(job) } else { None })
        };
        let mut chat = new_chat();
        let mut due = None;
        for turn in 1..=8 {
            let job = start(&mut chat, &format!("turn {turn}"));
            due = review_of(finish_saying(&mut chat, &job, "Go on.", Completion::default()));
            assert_eq!(due.is_some(), turn == 8, "turn {turn}");
        }
        let review = due.expect("a review after eight prompts");
        assert!(review.transcript.starts_with("Gale: turn 1") && review.transcript.ends_with("Rue: Go on."));
        let (id, memory) = (chat.current().id, r#"{"memories":["Gale trusts Peeta."]}"#);
        let remember = |arguments: &str| ToolCall {
            call_id: "m".into(),
            name: tools::REMEMBER.into(),
            arguments: arguments.into(),
            extra: String::new(),
        };

        // One at a time, even when asked.
        let mut actions = Vec::new();
        chat.review_memories(id, true, &mut actions);
        assert!(actions.is_empty());

        // The answer joins the memories once; a repeat of it is stale.
        chat.memories_reviewed(id, review.request, Ok((Some(remember(memory)), Usage::new(10, 5))), &mut actions);
        assert!(
            matches!(&actions[..], [Action::SaveSession(s)] if s.memories == ["Gale trusts Peeta."] && s.reviewed == 8)
        );
        chat.memories_reviewed(
            id,
            review.request,
            Ok((Some(remember(r#"{"memories":["Stale."]}"#)), Usage::default())),
            &mut Vec::new(),
        );
        assert_eq!(chat.current().memories, ["Gale trusts Peeta."]);

        // Not due again at once; /memorize reads what came since.
        let job = start(&mut chat, "turn 9");
        assert!(review_of(finish_saying(&mut chat, &job, "Go on.", Completion::default())).is_none());
        let mut actions = Vec::new();
        chat.review_memories(id, true, &mut actions);
        let forced = review_of(actions).expect("asked for");
        assert!(forced.transcript.starts_with("Gale: turn 9") && forced.instructions.contains("1. Gale trusts Peeta."));

        // A failed review changes nothing and lets the next one run.
        let error = Error::Response { code: None, message: "boom".into() };
        chat.memories_reviewed(id, forced.request, Err(error), &mut Vec::new());
        assert!(chat.current().reviewing.is_none() && chat.current().memories.len() == 1);

        // A review drops what it forgets by number; what was added meanwhile stays.
        let mut actions = Vec::new();
        chat.review_memories(id, true, &mut actions);
        let again = review_of(actions).expect("turn 9 is read again");
        chat.current().memories.push("Peeta is hurt.".into());
        let revision = remember(r#"{"forget":[1],"memories":["Gale distrusts Peeta."]}"#);
        chat.memories_reviewed(id, again.request, Ok((Some(revision), Usage::default())), &mut Vec::new());
        assert_eq!(chat.current().memories, ["Peeta is hurt.", "Gale distrusts Peeta."]);
    }

    #[test]
    fn stories_duplicate_exactly_or_as_a_frame() {
        let mut chat = new_chat();
        chat.current().cast.push(CastMember {
            id: "k".into(),
            name: "Rue".into(),
            description: "A hunter.".into(),
            present: true,
            ..CastMember::default()
        });
        let job = start(&mut chat, "Hello.");
        finish_saying(&mut chat, &job, "Hi.", Completion { usage: Usage::new(10, 5), ..Completion::default() });
        let original = chat.current();
        original.entries.last_mut().unwrap().message.cost = 0.25;
        (original.scene, original.memories, original.note) =
            ("The woods.".into(), vec!["A fact.".into()], "Be brief.".into());
        original.player.as_mut().unwrap().aliases = vec!["Darth Gale".into()];
        original.cast[0].aliases = vec!["The Girl on Fire".into()];
        let (source, source_session) = (original.id, original.session_id.clone());

        let mut actions = Vec::new();
        chat.duplicate(source, false, &mut actions);
        let [Action::SaveSession(copy)] = &actions[..] else { panic!("not saved") };
        assert!(copy.id != source_session && copy.title == "Hello. (copy)" && copy.messages.len() == 2);
        assert!(
            copy.scene == "The woods."
                && copy.memories == ["A fact."]
                && copy.note == "Be brief."
                && copy.cast.len() == 1
        );
        assert!(copy.messages.iter().all(|m| m.cost == 0.0), "the replies were paid for once");
        assert!(copy.cast[0].aliases.len() == 1 && copy.player.as_ref().is_some_and(|p| p.aliases.len() == 1));
        assert!(chat.current().id != source && chat.current().entries.len() == 2, "the copy is open");

        let mut actions = Vec::new();
        chat.duplicate(source, true, &mut actions);
        let [Action::SaveSession(frame)] = &actions[..] else { panic!("not saved") };
        assert!(
            frame.messages.is_empty() && frame.memories.is_empty() && frame.scene.is_empty() && frame.title.is_empty()
        );
        assert!(
            frame.cast.len() == 1
                && frame.note == "Be brief."
                && frame.player.is_some()
                && frame.world.as_deref() == Some("w")
        );
        assert!(
            frame.cast[0].aliases.is_empty() && frame.player.as_ref().is_some_and(|p| p.aliases.is_empty()),
            "former names would tell the model the old story"
        );
        assert!(chat.current().playable(), "a frame is ready to play");

        // A session not read yet is read first, then copied.
        let mut chat = Chat::new(None, Reasoning::Auto, vec![copy.summary()]);
        let unread = chat.conversations.iter().find(|c| c.session_id == copy.id).unwrap().id;
        let mut actions = Vec::new();
        chat.duplicate(unread, true, &mut actions);
        assert!(matches!(&actions[..], [Action::LoadSession { conversation, .. }] if *conversation == unread));
        let mut actions = Vec::new();
        chat.session_loaded(unread, Ok(copy.clone()), &mut actions);
        assert!(matches!(&actions[..], [Action::SaveSession(s)] if s.messages.is_empty() && s.cast.len() == 1));
    }

    #[test]
    fn pinned_stories_stay_when_the_rest_are_deleted() {
        let saved = |id: &str, updated| Session {
            id: id.into(),
            title: id.into(),
            updated,
            messages: vec![StoredMessage::new(Role::User, "hi".into())],
            ..Session::default()
        };
        let (a, b, c) = (saved("a", 3), saved("b", 2), saved("c", 1));
        let mut chat = Chat::new(None, Reasoning::Auto, vec![a.summary(), b.summary(), c.summary()]);
        let id = |chat: &Chat, session: &str| chat.conversations.iter().find(|c| c.session_id == session).unwrap().id;

        // Pinning writes only the pin, and a copy of a pinned story is not pinned.
        let mut actions = Vec::new();
        chat.toggle_pin(id(&chat, "b"), &mut actions);
        assert!(matches!(&actions[..], [Action::PinSession(s, true)] if s == "b"));
        assert_eq!(chat.totals().pinned, 1);
        let b_id = id(&chat, "b");
        chat.find(b_id).unwrap().load = Load::Loading;
        chat.session_loaded(b_id, Ok(b.clone()), &mut Vec::new());
        assert!(chat.find(b_id).unwrap().pinned, "reading it keeps the pin, which may not be written yet");
        let mut actions = Vec::new();
        chat.duplicate(b_id, false, &mut actions);
        assert!(matches!(&actions[..], [Action::SaveSession(s)] if !s.pinned && s.id != "b"));

        // The open story goes with the rest; the pinned one and the new
        // conversation in its place stay, in one write.
        chat.open(id(&chat, "a"), &mut Vec::new());
        let mut actions = Vec::new();
        assert_eq!(chat.purge(true, &mut actions), 3, "a, c and the copy");
        match &actions[..] {
            [Action::DeleteSessions(ids)] => assert!(ids.len() == 3 && ids.iter().all(|i| i != "b")),
            other => panic!("one deletion expected, got {} actions", other.len()),
        }
        let left: Vec<&str> = chat.conversations.iter().map(|c| c.session_id.as_str()).collect();
        assert_eq!(left.len(), 2);
        assert!(left.contains(&"b") && chat.current().is_fresh());

        let mut actions = Vec::new();
        assert_eq!(chat.purge(false, &mut actions), 1);
        assert!(matches!(&actions[..], [Action::DeleteSessions(ids)] if ids == &["b"]));
        assert!(chat.conversations.len() == 1 && chat.current().is_fresh(), "nothing saved is left");
        let mut actions = Vec::new();
        assert_eq!(chat.purge(false, &mut actions), 0);
        assert!(actions.is_empty(), "nothing to write");
    }

    #[test]
    fn clear_starts_over() {
        let mut chat = new_chat();
        let job = start(&mut chat, "hi");
        chat.composer.insert("/cl");
        let mut actions = Vec::new();
        let command = chat.commands()[chat.command_pick];
        chat.run_command(command, &mut actions);
        assert!(job.cancel.load(Ordering::Relaxed), "the running reply is stopped");
        assert!(
            matches!(&actions[..], [Action::DeleteSessions(_), Action::SaveSession(s)] if s.messages.is_empty() && s.player.is_some())
        );
        assert!(chat.current().entries.is_empty() && chat.current().playable());
        assert!(chat.composer.text().is_empty());

        // Closing the menu keeps it closed until the text changes.
        chat.composer.insert("/");
        chat.sync_command_menu();
        assert!(chat.menu == Some(Menu::Commands));
        chat.close_menu();
        chat.sync_command_menu();
        assert!(chat.menu.is_none() && chat.commands().is_empty());
        chat.composer.insert("c");
        assert_eq!(chat.commands(), [Command::Clear]);
    }

    #[test]
    fn characters_speak_and_join_through_tools() {
        let mut chat = new_chat();
        chat.current().cast.push(CastMember {
            id: "k".into(),
            name: "Katniss".into(),
            description: "A hunter.".into(),
            present: true,
            ..CastMember::default()
        });
        let job = start(&mut chat, "I call out.");
        assert!(
            job.tools
                && job.tool_choice == Some(openrp_core::ToolChoice::Required)
                && job.instructions.contains("There is no narrator")
        );

        // Speech shows while its call is written.
        chat.stream_event(job.conversation, job.stream, StreamEvent::Text("Leaves rustle.".into()));
        chat.stream_event(
            job.conversation,
            job.stream,
            StreamEvent::ToolCallStarted { index: 1, name: tools::SPEAK.into() },
        );
        let partial = r#"{"lines":[{"character":"Katniss","text":"Who's th"#;
        chat.stream_event(job.conversation, job.stream, StreamEvent::ToolCallDelta { index: 1, delta: partial.into() });
        let entry = chat.current().entries.last_mut().unwrap();
        entry.refresh_display(true, STORY);
        assert_eq!(entry.display, "**Katniss**: Who's th", "no narration");
        let asked = ToolCall {
            call_id: "c0".into(),
            name: tools::SPEAK.into(),
            arguments: r#"{"lines":[{"character":"Katniss","text":"Who's there?"}]}"#.into(),
            extra: String::new(),
        };
        assert!(
            start_over(&mut chat, &job, Completion { tool_calls: vec![asked], ..Completion::default() }).is_none(),
            "speech ends the turn"
        );

        // A reply that only created someone carries on by itself.
        let job = start(&mut chat, "Me.");
        let created = ToolCall {
            call_id: "c1".into(),
            name: tools::CREATE_CHARACTER.into(),
            arguments: r#"{"name":"Cato","description":"A career."}"#.into(),
            extra: String::new(),
        };
        let fresh = start_over(&mut chat, &job, Completion { tool_calls: vec![created], ..Completion::default() });
        let next = fresh.expect("the model continues after creating a character");
        assert!(chat.current().cast.iter().any(|m| m.name == "Cato" && m.present));
        let items = input_items(&next.history);
        assert!(
            items.iter().any(|i| matches!(i, InputItem::ToolOutput { output, .. } if output.contains("Cato joined")))
        );
        // The system prompt keeps its cast for the cache; the newcomer rides on the state.
        assert!(!next.instructions.contains("## Cato"));
        assert!(next.state.as_deref().is_some_and(|s| s.contains("# Cast since") && s.contains("## Cato")));

        // Speech ends the turn; its result goes back with the next prompt.
        let spoken = ToolCall {
            call_id: "c2".into(),
            name: tools::SPEAK.into(),
            arguments: r#"{"lines":[{"character":"Cato","action":"grins","text":"Found you."},{"character":"Katniss","text":"Run!"}]}"#.into(), extra: String::new() };
        assert!(
            start_over(&mut chat, &next, Completion { tool_calls: vec![spoken], ..Completion::default() }).is_none()
        );
        let entry = chat.current().entries.last_mut().unwrap();
        entry.refresh_display(false, STORY);
        assert_eq!(entry.display, "**Cato**: *grins* Found you.\n\n**Katniss**: Run!");
        assert_eq!(entry.message.tool_calls[0].output, "Spoken.");
        let follow = start(&mut chat, "I run.");
        assert!(
            matches!(input_items(&follow.history).last(), Some(InputItem::Message { text, .. }) if text == "I run.")
        );

        // Speech still being written when the user stops stays as text.
        chat.stream_event(
            follow.conversation,
            follow.stream,
            StreamEvent::ToolCallStarted { index: 0, name: tools::SPEAK.into() },
        );
        chat.stream_event(
            follow.conversation,
            follow.stream,
            StreamEvent::ToolCallDelta { index: 0, delta: r#"{"lines":[{"character":"Cato","text":"Wait"#.into() },
        );
        chat.stop(&mut Vec::new());
        let entry = chat.current().entries.last_mut().unwrap();
        entry.refresh_display(false, STORY);
        assert_eq!(entry.display, "**Cato**: Wait", "speech being written when the user stops stays");
        assert!(entry.message.tool_calls[0].output.starts_with("Not run") && entry.message.content.is_empty());
        assert_eq!(
            entry.message.tool_calls[0].call.arguments, r#"{"lines":[{"character":"Cato","text":"Wait"}]}"#,
            "valid JSON"
        );
    }

    /// Completes `job` and returns the request it led to, if any.
    fn start_over(chat: &mut Chat, job: &SendJob, completion: Completion) -> Option<SendJob> {
        next_send(finish(chat, job, completion))
    }

    #[test]
    fn tool_only_replies_carry_on_a_bounded_number_of_times() {
        let mut chat = new_chat();
        let mut job = start(&mut chat, "Go.");
        let mut rounds = 0;
        loop {
            let call = ToolCall {
                call_id: format!("c{rounds}"),
                name: tools::CREATE_CHARACTER.into(),
                arguments: format!(r#"{{"name":"N{rounds}","description":""}}"#),
                extra: String::new(),
            };
            match start_over(&mut chat, &job, Completion { tool_calls: vec![call], ..Completion::default() }) {
                Some(next) => {
                    rounds += 1;
                    job = next;
                }
                None => break,
            }
        }
        assert_eq!(rounds, 3);
        // A new prompt resets the count.
        assert_eq!(chat.current().auto_rounds, 3);
        start(&mut chat, "More.");
        assert_eq!(chat.current().auto_rounds, 0);
    }

    #[test]
    fn a_character_created_in_a_reply_speaks_in_it() {
        let mut chat = new_chat();
        let job = start(&mut chat, "I walk into the tavern and meet the barkeep, Mira.");
        assert!(job.state.as_deref().is_some_and(|s| s.contains("No one is in the scene yet")));
        // The model may list the speech before the character it needs.
        let speak = ToolCall {
            call_id: "s".into(),
            name: tools::SPEAK.into(),
            arguments: r#"{"lines":[{"character":"Mira","action":"wipes a glass","text":"What'll it be?"}]}"#.into(),
            extra: String::new(),
        };
        let create = ToolCall {
            call_id: "c".into(),
            name: tools::CREATE_CHARACTER.into(),
            arguments: r#"{"name":"Mira","description":"The barkeep."}"#.into(),
            extra: String::new(),
        };
        let next = start_over(&mut chat, &job, Completion { tool_calls: vec![speak, create], ..Completion::default() });
        assert!(next.is_none(), "she spoke: the turn is over");
        let calls = &chat.current().entries.last().unwrap().message.tool_calls;
        assert_eq!(calls[0].output, "Spoken.", "Mira was created before she spoke");
        let follow = start(&mut chat, "A beer, please.");
        assert!(
            follow.state.as_deref().is_some_and(|s| s.contains("## Mira\n\nThe barkeep."))
                && !follow.state.as_deref().is_some_and(|s| s.contains("No one is in the scene yet"))
        );
    }

    #[test]
    fn newcomers_are_introduced_or_described_before_the_story_moves_on() {
        let mut chat = new_chat();
        // Introduced in the speak call itself: cast at once, nothing to repair.
        let job = start(&mut chat, "I enter the cantina.");
        let introduced = r#"{"introduce":[{"name":"Rex","description":"A clone captain."}],"lines":[{"character":"Rex","text":"General."}]}"#;
        let speak = ToolCall {
            call_id: "s1".into(),
            name: tools::SPEAK.into(),
            arguments: introduced.into(),
            extra: String::new(),
        };
        assert!(start_over(&mut chat, &job, Completion { tool_calls: vec![speak], ..Completion::default() }).is_none());
        assert!(
            chat.current().cast.iter().any(|m| m.name == "Rex" && m.description == "A clone captain." && m.present)
        );
        let entry = chat.current().entries.last_mut().unwrap();
        entry.refresh_display(false, STORY);
        assert_eq!(entry.display, "*Rex joins the story*\n\n**Rex**: General.");

        // Someone acting without being introduced is not cast half-made: the
        // model is made to describe them next.
        let job = start(&mut chat, "Who else is here?");
        let skipped =
            r#"{"introduce":[],"lines":[{"character":"Kicker","action":"checks his rifle","text":"Just us, sir."}]}"#;
        let speak = ToolCall {
            call_id: "s2".into(),
            name: tools::SPEAK.into(),
            arguments: skipped.into(),
            extra: String::new(),
        };
        let repair = start_over(&mut chat, &job, Completion { tool_calls: vec![speak], ..Completion::default() })
            .expect("a repair");
        assert!(!chat.current().cast.iter().any(|m| m.name == "Kicker"));
        assert_eq!(repair.tool_choice, Some(openrp_core::ToolChoice::Function(tools::CREATE_CHARACTER)));
        let items = input_items(&repair.history);
        assert!(
            items.iter().any(|i| matches!(i, InputItem::ToolOutput { output, .. } if output.contains("Not in the cast with a description: Kicker")))
        );

        // The description arrives; the turn was already shown, so it ends there.
        let described = ToolCall {
            call_id: "c1".into(),
            name: tools::CREATE_CHARACTER.into(),
            arguments: r#"{"name":"Kicker","description":"A clone trooper."}"#.into(),
            extra: String::new(),
        };
        assert!(
            start_over(&mut chat, &repair, Completion { tool_calls: vec![described], ..Completion::default() })
                .is_none()
        );
        assert!(chat.current().cast.iter().any(|m| m.name == "Kicker" && m.description == "A clone trooper."));
        let next = start(&mut chat, "Good.");
        assert_eq!(next.tool_choice, Some(openrp_core::ToolChoice::Required), "back to normal");

        // A model that never describes them is asked once: a repair that
        // fails is not repaired again.
        let skipped = r#"{"introduce":[],"lines":[{"character":"Echo","text":"Hey."}]}"#;
        let mut job = next;
        let mut calls = vec![ToolCall {
            call_id: "s3".into(),
            name: tools::SPEAK.into(),
            arguments: skipped.into(),
            extra: String::new(),
        }];
        let mut rounds = 0;
        while let Some(again) =
            start_over(&mut chat, &job, Completion { tool_calls: std::mem::take(&mut calls), ..Completion::default() })
        {
            rounds += 1;
            job = again;
            calls = vec![ToolCall {
                call_id: format!("x{rounds}"),
                name: tools::CREATE_CHARACTER.into(),
                arguments: r#"{"name":"Echo","description":""}"#.into(),
                extra: String::new(),
            }];
        }
        assert_eq!(rounds, 1);
    }

    /// Draws `chat` once in a small window, as the app's frame does: the
    /// screen with what `ui` holds of the pointer and the keys.
    fn frame(chat: &mut Chat, ui: &mut Ui, fonts: &crate::text::Fonts, time: f32) {
        let view = Rect::new(0.0, 0.0, 1100.0, 420.0);
        let (mut atlas, mut images) = (crate::text::GlyphAtlas::default(), crate::image::ImageAtlas::default());
        let mut instances = Vec::new();
        ui.begin(1.0, time);
        let palette = Scheme::default().palette();
        let mut p = Painter::new(fonts, (&mut atlas, &mut images), &mut instances, 1.0, view, palette);
        chat.draw(&mut p, ui, view, Scheme::default(), &mut Vec::new());
        ui.end();
    }

    #[test]
    fn a_dragged_selection_is_text_to_copy() {
        let fonts = crate::text::Fonts::load();
        let mut chat = snapshot::story(std::path::Path::new("no-pictures"));
        let mut ui = Ui::default();
        ui.mouse = (-1.0, -1.0);
        frame(&mut chat, &mut ui, &fonts, 1.0);
        // Press down the page until the press lands on a line of the story.
        let mut time = 2.0;
        let mut found = None;
        'search: for y in (100..360).step_by(6) {
            for x in (300..800).step_by(40) {
                ui.mouse = (x as f32, y as f32);
                ui.press(time);
                frame(&mut chat, &mut ui, &fonts, time);
                time += 1.0;
                if chat.selection.is_some() {
                    found = Some(ui.mouse);
                    break 'search;
                }
                // Let go off the window: nothing is clicked.
                (ui.mouse, ui.down, ui.released) = ((-1.0, -1.0), false, true);
                frame(&mut chat, &mut ui, &fonts, time);
            }
        }
        let (x, y) = found.expect("a press on the story's text starts a selection");
        assert_eq!(chat.selected_text(), None, "nothing is selected before the pointer moves");
        // A selection in the composer gives way to it.
        chat.composer.insert("typed");
        chat.composer.select_all();
        ui.mouse = (x + 120.0, y + 40.0);
        frame(&mut chat, &mut ui, &fonts, time);
        (ui.down, ui.released) = (false, true);
        frame(&mut chat, &mut ui, &fonts, time + 1.0);
        let text = chat.selected_text().expect("the dragged selection has text");
        assert!(!text.trim().is_empty() && !chat.dragging);
        // What Ctrl+C does with it, and that an empty copy after it keeps it.
        let mut clipboard = Clipboard::default();
        clipboard.copy(&text);
        clipboard.copy("");
        assert_eq!(clipboard.paste(), Some(text));
        // A press starting another selection takes the composer's away.
        ui.mouse = (x, y);
        ui.press(time + 10.0);
        frame(&mut chat, &mut ui, &fonts, time + 10.0);
        assert!(chat.composer.selection().is_empty());
    }

    #[test]
    fn page_keys_scroll_the_page_on_top() {
        let fonts = crate::text::Fonts::load();
        let mut chat = snapshot::story(std::path::Path::new("no-pictures"));
        let mut ui = Ui::default();
        ui.mouse = (-1.0, -1.0);
        frame(&mut chat, &mut ui, &fonts, 1.0);
        frame(&mut chat, &mut ui, &fonts, 2.0);
        let bottom = chat.scroll_target;
        assert!(bottom > 0.0 && chat.stick_to_bottom, "the story is taller than the window and opens at its end");
        // Page Up, wherever the pointer is; Page Down returns to the end.
        ui.page = -1.0;
        frame(&mut chat, &mut ui, &fonts, 3.0);
        assert!(chat.scroll_target < bottom && !chat.stick_to_bottom);
        ui.page = 1.0;
        frame(&mut chat, &mut ui, &fonts, 4.0);
        assert!((chat.scroll_target - bottom).abs() < 0.5 && chat.stick_to_bottom);
        // Under the settings the story stays put: the keys are theirs.
        chat.settings_open = true;
        ui.page = -1.0;
        frame(&mut chat, &mut ui, &fonts, 5.0);
        assert!(chat.stick_to_bottom && ui.page == 0.0);
        // So does an open list, which moves its picked row instead.
        chat.settings_open = false;
        chat.open_spotlight();
        ui.page = -1.0;
        frame(&mut chat, &mut ui, &fonts, 6.0);
        assert!(chat.stick_to_bottom);
    }

    #[test]
    fn side_buttons_go_back_and_forward_between_pages() {
        let fonts = crate::text::Fonts::load();
        let dir = std::path::Path::new("no-pictures");
        let mut chat = snapshot::story(dir);
        snapshot::library(&mut chat, dir);
        let mut ui = Ui::default();
        ui.mouse = (-1.0, -1.0);
        let mut actions = Vec::new();
        let story = chat.current;
        let form = |chat: &Chat| chat.library.form_id().map(str::to_owned);
        // The story, the characters, one character's form: three places.
        frame(&mut chat, &mut ui, &fonts, 1.0);
        chat.show(Page::Library(Kind::Character));
        frame(&mut chat, &mut ui, &fonts, 2.0);
        chat.library.open_form(Kind::Character, "mira");
        frame(&mut chat, &mut ui, &fonts, 3.0);
        chat.travel(true, &mut actions);
        assert_eq!(form(&chat).as_deref(), Some("mira"), "nothing is ahead yet");
        chat.travel(false, &mut actions);
        assert!(chat.page == Page::Library(Kind::Character) && form(&chat).is_none());
        chat.travel(false, &mut actions);
        assert!(chat.page == Page::Chat && chat.current == story);
        chat.travel(false, &mut actions);
        assert!(chat.page == Page::Chat && chat.current == story, "nowhere further back");
        chat.travel(true, &mut actions);
        chat.travel(true, &mut actions);
        assert!(chat.page == Page::Library(Kind::Character));
        assert_eq!(form(&chat).as_deref(), Some("mira"));
        // Back first closes what is open over the page; forward waits for it.
        chat.travel(false, &mut actions);
        chat.settings_open = true;
        chat.travel(true, &mut actions);
        assert!(chat.settings_open && form(&chat).is_none(), "nothing moved under the settings");
        chat.travel(false, &mut actions);
        assert!(!chat.settings_open && chat.page == Page::Library(Kind::Character) && form(&chat).is_none());
        chat.travel(true, &mut actions);
        assert_eq!(form(&chat).as_deref(), Some("mira"));
        // A story deleted since is passed over on the way back.
        chat.open(story, &mut actions);
        frame(&mut chat, &mut ui, &fonts, 4.0);
        chat.go_home();
        frame(&mut chat, &mut ui, &fonts, 5.0);
        let home = chat.current;
        chat.delete_conversation(story, &mut actions);
        chat.travel(false, &mut actions);
        assert!(chat.page == Page::Library(Kind::Character));
        assert_eq!(form(&chat).as_deref(), Some("mira"));
        chat.travel(true, &mut actions);
        assert!(chat.page == Page::Chat && chat.current == home);
    }
}
