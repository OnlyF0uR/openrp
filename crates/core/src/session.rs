//! Chat sessions saved as one JSON file each in `~/.openrp/sessions/`.
//!
//! Next to them, `.index.json` holds a [`SessionSummary`] per session so the
//! sidebar and usage totals load without reading any message bodies. The
//! index is a cache: [`SessionStore::list`] reconciles it against the files
//! on disk (a directory listing plus modification times, no reads) and
//! re-reads only sessions that are new or changed since the index was
//! written, so a crash between the two writes of a save heals itself.
//!
//! Files are written atomically with the same private permissions as the
//! config. Fields added later must be `#[serde(default)]` so older files keep
//! loading. Each file records the [`Session::VERSION`] that wrote it: an
//! older one is upgraded as it is read, and one from a newer version of the
//! app is listed but never opened, since saving it here would drop what this
//! version does not know.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::{Config, write_private};
use crate::error::{Error, Result};
use crate::library::LoreEntry;
use crate::responses::{Role, Usage};

/// Most characters of a chat's latest words its index entry keeps.
const PREVIEW_CHARS: usize = 120;
/// Most faces of a story's cast its index entry keeps.
const FACES: usize = 5;

/// The latest words of a chat, as the sidebar shows them under its name:
/// its last message (`You: ` before the user's) on one line, without
/// emphasis marks or an out-of-character instruction (`/ooc`); empty when
/// nothing was said yet.
#[must_use]
pub fn preview<'a>(messages: impl DoubleEndedIterator<Item = &'a StoredMessage>) -> String {
    for message in messages.rev().filter(|m| !m.failed && !m.compaction) {
        let said = message.content.split("\n/ooc").next().unwrap_or_default();
        if said.trim_start().starts_with("/ooc") {
            continue;
        }
        let line: String = said.split_whitespace().collect::<Vec<_>>().join(" ");
        let line: String = line.chars().filter(|c| !matches!(c, '*' | '_' | '`')).take(PREVIEW_CHARS).collect();
        let line = line.trim();
        if !line.is_empty() {
            return if message.role == Role::User { format!("You: {line}") } else { line.to_owned() };
        }
    }
    String::new()
}

/// The members of `cast` present in the scene, as an index entry keeps them.
#[must_use]
pub fn faces(cast: &[CastMember]) -> Vec<Partner> {
    cast.iter().filter(|m| m.present).take(FACES).map(CastMember::face).collect()
}

/// Name of the index file. The leading dot keeps it out of session scans,
/// since `.` is not a valid id character.
const INDEX_FILE: &str = ".index.json";

/// How a story is told, as the user directs it: how boldly, and how much
/// each reply says. The app turns it into instructions (and, where the
/// provider takes one, a sampling temperature).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Direction {
    /// How freely the story is written.
    #[serde(skip_serializing_if = "is_default")]
    pub creativity: Creativity,
    /// How long replies run.
    #[serde(skip_serializing_if = "is_default")]
    pub length: Length,
    /// How soon things happen.
    #[serde(skip_serializing_if = "is_default")]
    pub pace: Pace,
}

/// How soon things happen in a story. A value from a newer version reads
/// as the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pace {
    /// Stays in the moment; the user moves things on.
    Slow,
    /// Something happens in every reply.
    Eventful,
    /// As the scene asks. Last: what is not known reads as it.
    #[default]
    #[serde(other)]
    Natural,
}

/// How freely a story is written. A value from a newer version reads as
/// the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Creativity {
    /// Plausible, consistent, restrained.
    Grounded,
    /// Vivid detail and surprising choices.
    Vivid,
    /// Bold turns and impulsive characters.
    Wild,
    /// As the model writes by default. Last: what is not known reads as it.
    #[default]
    #[serde(other)]
    Balanced,
}

/// How much each reply of a story says. A value from a newer version reads
/// as the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Length {
    /// A line or two.
    Short,
    /// A full beat of the scene.
    Long,
    /// As the moment needs. Last: what is not known reads as it.
    #[default]
    #[serde(other)]
    Medium,
}

/// What kind of conversation a session is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// A chat with one character, who answers in plain text: the cast holds
    /// only them, and no tools are offered, so even small models keep up.
    Chat,
    /// A story in a world, told by a cast through tools (or, without a
    /// world, a plain chat from before worlds). Last: what is not known
    /// reads as it.
    #[default]
    #[serde(other)]
    Story,
}

impl CastMember {
    /// Who they are at a glance: what the sidebar and Home show of them.
    #[must_use]
    pub fn face(&self) -> Partner {
        Partner {
            id: self.id.clone(),
            name: self.name.clone(),
            portrait: self.portrait.clone(),
            color: self.color.clone(),
        }
    }
}

/// Who a chat is with, as the sidebar shows them before the chat is read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Partner {
    /// The library character they were cast from (see [`CastMember::id`]).
    pub id: String,
    /// Their name.
    pub name: String,
    /// Portrait file name in [`Portraits`](crate::Portraits); empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub portrait: String,
    /// Their colour as `#rrggbb`; empty for one picked from their name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
}

/// One saved conversation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// The format version that wrote the file; `0` for files from before
    /// versions were recorded.
    pub version: u32,
    /// Identifier, also the file name without `.json`.
    pub id: String,
    /// Sidebar title, taken from the first prompt.
    pub title: String,
    /// Creation time, seconds since the Unix epoch.
    pub created: u64,
    /// Last activity, seconds since the Unix epoch.
    pub updated: u64,
    /// Pinned by the user: listed above the others, and kept when the
    /// unpinned ones are deleted.
    #[serde(skip_serializing_if = "is_default")]
    pub pinned: bool,
    /// A story told by a cast, or a chat with one character.
    #[serde(skip_serializing_if = "is_default")]
    pub mode: Mode,
    /// Id of the [`World`](crate::World) this story is played in; `None` for
    /// a chat with a character, or a plain chat from before worlds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world: Option<String>,
    /// The characters taking part in this story; in a chat, the one
    /// character it is with.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cast: Vec<CastMember>,
    /// Who the user plays; `None` until they say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player: Option<Player>,
    /// Where the story is now and what it is like (place, time, mood), as
    /// the model last set it; empty until it does.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scene: String,
    /// What the story must not forget (promises, secrets, injuries), one
    /// fact each, kept by the model and editable by the user.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub memories: Vec<String>,
    /// The user's guidance for the whole story (tone, pacing, limits),
    /// sent with every request.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// How boldly and at what length the story is told.
    #[serde(skip_serializing_if = "is_default")]
    pub direction: Direction,
    /// The model the story is told with; empty for a story from before
    /// stories kept one (the app's latest pick tells it).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// The reasoning effort asked of `model`, by its API name (`auto` for
    /// the model's default); empty without a model.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
    /// How many of the story's prompts (and their replies) the memory
    /// reviews have read, so the next one covers only what came after.
    #[serde(skip_serializing_if = "is_default")]
    pub reviewed: usize,
    /// Every turn, oldest first.
    pub messages: Vec<StoredMessage>,
}

/// A character taking part in a story.
///
/// A copy, not a reference: taken from the [`Character`](crate::Character)
/// library when cast (or made up by the model during the story), so later
/// edits or deletions in the library never change a story.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CastMember {
    /// The library character's id, or a fresh one for a character the
    /// model created.
    #[serde(alias = "character")]
    pub id: String,
    /// Display name, also how the model refers to them.
    pub name: String,
    /// Names they went by before (renamed by the user or the model), so
    /// earlier turns that use them still mean this character.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Who they are, for the model.
    pub description: String,
    /// Portrait file name in [`Portraits`](crate::Portraits); empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub portrait: String,
    /// Their colour in the app (name, portrait ring, bubble) as `#rrggbb`;
    /// empty for one picked from their name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// Example dialogue showing how they talk, from their library character.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub examples: String,
    /// What they know about, from their library character: read by the
    /// model when the story mentions it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lore: Vec<LoreEntry>,
    /// What they privately feel and want now, as the model last noted it;
    /// empty until it does. It rides on the story state, so a character
    /// holds on to a grudge or a plan from one reply to the next.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mind: String,
    /// In the current scene; absent characters belong to the story but are
    /// elsewhere.
    pub present: bool,
}

/// The character the user plays in a story.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Player {
    /// Their name.
    pub name: String,
    /// Names they went by before, as for [`CastMember::aliases`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Who they are, for the model.
    pub description: String,
    /// Portrait file name in [`Portraits`](crate::Portraits); empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub portrait: String,
    /// Their colour in the app (name, portrait ring, bubble) as `#rrggbb`;
    /// empty for one picked from their name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
}

/// Renames someone known by `name` (and `aliases`) to `new_name`, keeping
/// the old name as an alias so earlier turns still mean them; a name they
/// had before stops being an alias.
pub fn rename(name: &mut String, aliases: &mut Vec<String>, new_name: &str) {
    let new_name = new_name.trim();
    if new_name.is_empty() || name.as_str() == new_name {
        return;
    }
    let old = std::mem::replace(name, new_name.to_owned());
    aliases.retain(|a| !a.trim().eq_ignore_ascii_case(new_name) && !a.trim().eq_ignore_ascii_case(&old));
    if !old.trim().is_empty() && !old.trim().eq_ignore_ascii_case(new_name) {
        aliases.push(old);
    }
}

/// A tool call a reply made, with the result sent back to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResult {
    /// The call as the model made it.
    #[serde(flatten)]
    pub call: crate::responses::ToolCall,
    /// What the model was told about it.
    #[serde(default)]
    pub output: String,
}

impl Session {
    /// The format this version of the app writes; 2 added cast members'
    /// examples and lore, greetings swiped between and the player's portrait;
    /// 3 added chats with one character (`mode`), which an older version
    /// would take for a plain chat and break.
    pub const VERSION: u32 = 3;

    /// Who a chat is with: its cast's one member. `None` for a story.
    #[must_use]
    pub fn partner(&self) -> Option<&CastMember> {
        if self.mode == Mode::Chat { self.cast.first() } else { None }
    }

    /// Total spent on this session in USD, the replies swiped away included.
    #[must_use]
    pub fn cost(&self) -> f64 {
        self.messages.iter().map(StoredMessage::total_cost).sum()
    }

    /// Total tokens billed for this session, the replies swiped away included.
    #[must_use]
    pub fn tokens(&self) -> u64 {
        self.messages.iter().map(StoredMessage::total_tokens).fold(0, u64::saturating_add)
    }

    /// Brings a session written by an older format up to this one.
    pub(crate) fn upgrade(&mut self) {
        if self.version == 0 {
            // `reviewed` counted messages; it counts prompts now, which
            // deleting replies or summarising does not shift.
            self.reviewed = self.messages.iter().take(self.reviewed).filter(|m| m.is_prompt()).count();
        }
        self.version = Self::VERSION;
    }

    /// The index entry for this session.
    #[must_use]
    pub fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            title: self.title.clone(),
            created: self.created,
            updated: self.updated,
            pinned: self.pinned,
            mode: self.mode,
            world: self.world.clone(),
            partner: self.partner().map(CastMember::face),
            faces: if self.mode == Mode::Chat { Vec::new() } else { faces(&self.cast) },
            preview: if self.mode == Mode::Chat {
                preview(self.messages.iter())
            } else {
                self.scene.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(PREVIEW_CHARS).collect()
            },
            cost: self.cost(),
            tokens: self.tokens(),
        }
    }
}

/// What the sidebar and usage totals need to know about a session, without
/// its messages.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSummary {
    /// Session id.
    pub id: String,
    /// Sidebar title.
    pub title: String,
    /// Creation time, seconds since the Unix epoch.
    pub created: u64,
    /// Last activity, seconds since the Unix epoch.
    pub updated: u64,
    /// Pinned by the user.
    #[serde(skip_serializing_if = "is_default")]
    pub pinned: bool,
    /// A story, or a chat with one character.
    #[serde(skip_serializing_if = "is_default")]
    pub mode: Mode,
    /// The world played in, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world: Option<String>,
    /// Who a chat is with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partner: Option<Partner>,
    /// Who is in a story's scene, the first few.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub faces: Vec<Partner>,
    /// A chat's latest words (see [`preview`]), or where a story is now.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub preview: String,
    /// Total spent in USD.
    pub cost: f64,
    /// Total tokens billed.
    pub tokens: u64,
}

/// One turn of a saved session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredMessage {
    /// Author.
    pub role: Role,
    /// Text of the prompt or reply (or the error, when `failed`).
    pub content: String,
    /// The model's reasoning, for replies from thinking models.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    /// How long the model reasoned before answering, in milliseconds
    /// (0 when unknown or it did not reason).
    #[serde(default, skip_serializing_if = "is_default")]
    pub reasoning_ms: u64,
    /// Model that wrote a reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Tokens billed for a reply.
    #[serde(default, skip_serializing_if = "is_default")]
    pub usage: Usage,
    /// What a reply cost in USD, at the prices when it was written.
    #[serde(default, skip_serializing_if = "is_default")]
    pub cost: f64,
    /// The turn is an error message, not model output.
    #[serde(default, skip_serializing_if = "is_default")]
    pub failed: bool,
    /// Tools a reply called, with their results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolResult>,
    /// A summary that replaces every earlier message when talking to the
    /// model, written when the conversation outgrew the context window.
    /// The earlier messages stay in the session for the user.
    #[serde(default, skip_serializing_if = "is_default")]
    pub compaction: bool,
    /// For a summary: how many of the messages right before it it leaves
    /// out, so the model reads them word for word after it (the latest
    /// turns, which carry the characters' voices).
    #[serde(default, skip_serializing_if = "is_default")]
    pub kept: usize,
    /// For a prompt: the other replies it got, each a run of messages as
    /// they followed it, oldest first; the one shown follows the prompt.
    /// For a story's greeting (a reply before any prompt): the other
    /// greetings, one message each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub swipes: Vec<Vec<StoredMessage>>,
    /// For a message with `swipes`: where the one shown sits among them.
    #[serde(default, skip_serializing_if = "is_default")]
    pub swipe: usize,
    /// What a reply's tool calls changed in its story, so deleting or
    /// regenerating it can undo that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<StoryChange>,
    /// For the last prompt a memory review read: what the review changed,
    /// so a story branched off before it can undo that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
}

/// What a memory review changed: see [`StoredMessage::review`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    /// Memories it added.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// Memories it dropped, as outdated or merged into others.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<String>,
    /// How many prompts reviews had read before it ([`Session::reviewed`]).
    #[serde(skip_serializing_if = "is_default")]
    pub before: usize,
}

impl Review {
    /// What a review made of the memories `before` it, `after` it, when
    /// `read` prompts had been read before.
    #[must_use]
    pub fn between(before: &[String], after: &[String], read: usize) -> Self {
        let only = |these: &[String], those: &[String]| these.iter().filter(|m| !those.contains(m)).cloned().collect();
        Self { added: only(after, before), dropped: only(before, after), before: read }
    }

    /// Takes back out of `memories` what it added, and puts back what it
    /// dropped. What the user edited since stays.
    pub fn undo(&self, memories: &mut Vec<String>) {
        memories.retain(|m| !self.added.contains(m));
        let missing: Vec<String> = self.dropped.iter().filter(|m| !memories.contains(m)).cloned().collect();
        // Older than what is left, so first.
        memories.splice(0..0, missing);
    }
}

/// What a reply changed in its story: each cast member it touched, as they
/// were before (`None` when it added them) and after, those it took out of
/// the story, the scene before and after when it set a new one, and the
/// memories it added.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryChange {
    /// (before, after) of each member it added or changed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cast: Vec<(Option<CastMember>, CastMember)>,
    /// Members it took out of the story for good (one who died), as they
    /// were before, with where they stood in the cast.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<(usize, CastMember)>,
    /// (before, after) of the scene, if it set one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<(String, String)>,
    /// Memories it added.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub memories: Vec<String>,
    /// (id, before, after) of the members of whom only [`CastMember::mind`]
    /// changed, which happens in most replies: their whole record twice in
    /// each would swell the file.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub minds: Vec<(String, String, String)>,
}

/// Whether `a` and `b` are the same but for what is on their mind.
fn same_but_mind(a: &CastMember, b: &CastMember) -> bool {
    let CastMember { id, name, aliases, description, portrait, color, examples, lore, mind: _, present } = a;
    (id, name, aliases, description) == (&b.id, &b.name, &b.aliases, &b.description)
        && (portrait, color, examples, lore, present) == (&b.portrait, &b.color, &b.examples, &b.lore, &b.present)
}

impl StoryChange {
    /// What turned `cast` and `scene` into `cast_after` and `scene_after`
    /// while `remembered` was added to the memories; `None` when nothing
    /// changed. Tools never remove memories.
    #[must_use]
    pub fn between(
        cast: &[CastMember],
        scene: &str,
        cast_after: &[CastMember],
        scene_after: &str,
        remembered: &[String],
    ) -> Option<Self> {
        let changed = cast_after.iter().filter_map(|after| {
            let before = cast.iter().find(|m| m.id == after.id);
            let changed = before.is_none_or(|before| !same_but_mind(before, after));
            changed.then(|| (before.cloned(), after.clone()))
        });
        let minds = cast_after.iter().filter_map(|after| {
            let before = cast.iter().find(|m| m.id == after.id)?;
            (before.mind != after.mind && same_but_mind(before, after))
                .then(|| (after.id.clone(), before.mind.clone(), after.mind.clone()))
        });
        let removed = cast.iter().enumerate().filter(|(_, m)| !cast_after.iter().any(|a| a.id == m.id));
        let change = Self {
            cast: changed.collect(),
            removed: removed.map(|(index, member)| (index, member.clone())).collect(),
            scene: (scene != scene_after).then(|| (scene.to_owned(), scene_after.to_owned())),
            memories: remembered.to_vec(),
            minds: minds.collect(),
        };
        (change != Self::default()).then_some(change)
    }

    /// Undoes the change in `cast`, `scene` and `memories`, except where
    /// something changed them again since (the user, or a later reply not
    /// undone).
    pub fn undo(&self, cast: &mut Vec<CastMember>, scene: &mut String, memories: &mut Vec<String>) {
        for memory in &self.memories {
            if let Some(index) = memories.iter().rposition(|m| m == memory) {
                memories.remove(index);
            }
        }
        for (id, before, after) in &self.minds {
            if let Some(member) = cast.iter_mut().find(|m| m.id == *id && m.mind == *after) {
                member.mind.clone_from(before);
            }
        }
        for (before, after) in self.cast.iter().rev() {
            let Some(index) = cast.iter().position(|m| m == after) else { continue };
            match before {
                Some(before) => cast[index] = before.clone(),
                None => {
                    cast.remove(index);
                }
            }
        }
        // Back where they stood, unless someone with their id came back since.
        for (index, member) in &self.removed {
            if !cast.iter().any(|m| m.id == member.id) {
                cast.insert((*index).min(cast.len()), member.clone());
            }
        }
        if let Some((before, after)) = &self.scene
            && scene == after
        {
            scene.clone_from(before);
        }
    }

    /// Makes the change again after [`StoryChange::undo`], in `cast`,
    /// `scene` and `memories`, except where something changed them since.
    pub fn redo(&self, cast: &mut Vec<CastMember>, scene: &mut String, memories: &mut Vec<String>) {
        for (before, after) in &self.cast {
            match before {
                Some(before) => {
                    if let Some(member) = cast.iter_mut().find(|m| *m == before) {
                        *member = after.clone();
                    }
                }
                None if !cast.iter().any(|m| m.id == after.id) => cast.push(after.clone()),
                None => {}
            }
        }
        for (id, before, after) in &self.minds {
            if let Some(member) = cast.iter_mut().find(|m| m.id == *id && m.mind == *before) {
                member.mind.clone_from(after);
            }
        }
        for (_, member) in &self.removed {
            cast.retain(|m| m != member);
        }
        if let Some((before, after)) = &self.scene
            && scene == before
        {
            scene.clone_from(after);
        }
        for memory in &self.memories {
            if !memories.contains(memory) {
                memories.push(memory.clone());
            }
        }
    }
}

impl StoredMessage {
    /// A plain message without reply metadata.
    #[must_use]
    pub fn new(role: Role, content: String) -> Self {
        Self {
            role,
            content,
            reasoning: String::new(),
            reasoning_ms: 0,
            model: None,
            usage: Usage::default(),
            cost: 0.0,
            failed: false,
            tool_calls: Vec::new(),
            compaction: false,
            kept: 0,
            swipes: Vec::new(),
            swipe: 0,
            change: None,
            review: None,
        }
    }

    /// A prompt the user sent (not an error note).
    #[must_use]
    pub fn is_prompt(&self) -> bool {
        self.role == Role::User && !self.failed
    }

    /// A reply the model wrote (not an error note or a summary).
    #[must_use]
    pub fn is_reply(&self) -> bool {
        self.role == Role::Assistant && !self.failed && !self.compaction
    }

    /// What this message and the replies swiped away under it cost, in USD.
    #[must_use]
    pub fn total_cost(&self) -> f64 {
        self.cost + self.swipes.iter().flatten().map(Self::total_cost).sum::<f64>()
    }

    /// Tokens billed for this message and the replies swiped away under it.
    #[must_use]
    pub fn total_tokens(&self) -> u64 {
        self.swipes.iter().flatten().map(Self::total_tokens).fold(self.usage.total(), u64::saturating_add)
    }
}

/// A message matching a content search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// Session id.
    pub session: String,
    /// Session title.
    pub title: String,
    /// The matching line, shortened around the match.
    pub snippet: String,
    /// Session's last activity, for ranking.
    pub updated: u64,
}

/// Whether `value` is its type's default, so it is left out of the file.
pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Seconds since the Unix epoch.
#[must_use]
pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// A fresh, file-name-safe id for a session, world or character: the
/// creation time in hex nanoseconds, made unique within the process (two ids
/// asked for in the same tick, on a clock that ticks in microseconds, differ).
#[must_use]
pub fn new_id() -> String {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now =
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    let mut last = LAST.load(Ordering::Relaxed);
    let id = loop {
        let next = now.max(last.saturating_add(1));
        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break next,
            Err(actual) => last = actual,
        }
    };
    format!("{id:x}")
}

/// Ids become file names, so only a conservative character set is allowed.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// On-disk shape of [`INDEX_FILE`].
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    version: u32,
    sessions: Vec<SessionSummary>,
}

/// Reads and writes the session files in one directory, keeping the index
/// up to date.
#[derive(Debug)]
pub struct SessionStore {
    dir: PathBuf,
    /// Summaries, newest first. Valid once `indexed` is set.
    index: Vec<SessionSummary>,
    indexed: bool,
}

impl SessionStore {
    /// The store in `~/.openrp/sessions`.
    ///
    /// # Errors
    /// [`Error::NoHomeDir`] if the platform reports no home directory.
    pub fn open() -> Result<Self> {
        Ok(Self::at(Config::dir()?.join("sessions")))
    }

    /// A store in an explicit directory (created on first save). Cheap: no
    /// I/O happens until a method needs it.
    #[must_use]
    pub fn at(dir: PathBuf) -> Self {
        Self { dir, index: Vec::new(), indexed: false }
    }

    /// The directory holding the session files.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        if valid_id(id) {
            Ok(self.dir.join(format!("{id}.json")))
        } else {
            Err(Error::Io(std::io::Error::new(ErrorKind::InvalidInput, "invalid session id")))
        }
    }

    /// Summaries of every session, most recently updated first, plus the
    /// errors of session files that could not be read (those files are left
    /// untouched and not listed).
    ///
    /// Reads only the index, re-reading session files that are missing from
    /// it or changed after it was written.
    ///
    /// # Errors
    /// The directory exists but cannot be listed.
    pub fn list(&mut self) -> Result<(Vec<SessionSummary>, Vec<Error>)> {
        let index_path = self.dir.join(INDEX_FILE);
        let (mut index, index_time) = match fs::read(&index_path) {
            // A corrupt index is rebuilt from the session files.
            Ok(bytes) => match serde_json::from_slice::<Index>(&bytes) {
                Ok(index) => (index.sessions, fs::metadata(&index_path).and_then(|m| m.modified()).ok()),
                Err(_) => (Vec::new(), None),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => (Vec::new(), None),
            Err(e) => return Err(e.into()),
        };
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };

        let (mut on_disk, mut errors, mut changed) = (HashSet::new(), Vec::new(), false);
        for entry in entries.into_iter().flatten() {
            let entry = entry?;
            let path = entry.path();
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).filter(|id| valid_id(id)) else {
                continue;
            };
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            on_disk.insert(id.to_owned());
            let known = index.iter().position(|s| s.id == id);
            let modified = entry.metadata().and_then(|m| m.modified()).ok();
            let stale = match (known, index_time, modified) {
                (Some(_), Some(indexed), Some(modified)) => modified > indexed,
                _ => true,
            };
            if !stale {
                continue;
            }
            // A story from a newer version is listed, though it won't open.
            match self.read(id) {
                Ok(session) => {
                    let summary = session.summary();
                    match known {
                        Some(i) => index[i] = summary,
                        None => index.push(summary),
                    }
                    changed = true;
                }
                Err(e) => {
                    // Keep a stale entry out of the list rather than show it.
                    if let Some(i) = known {
                        index.remove(i);
                    }
                    errors.push(e);
                }
            }
        }
        let before = index.len();
        index.retain(|s| on_disk.contains(&s.id));
        changed |= index.len() != before;

        index.sort_by_key(|s| std::cmp::Reverse(s.updated));
        self.index = index;
        self.indexed = true;
        if changed && let Err(e) = self.write_index() {
            // Listing still worked; the next save retries the write.
            errors.push(e);
        }
        Ok((self.index.clone(), errors))
    }

    /// Reads one session with all its messages, upgraded to this format.
    ///
    /// # Errors
    /// An invalid id, a missing or unreadable file, malformed JSON, or
    /// [`Error::Newer`] for a session saved by a newer version of the app.
    pub fn load(&self, id: &str) -> Result<Session> {
        let session = self.read(id)?;
        if session.version > Session::VERSION {
            return Err(Error::Newer { what: "story" });
        }
        Ok(session)
    }

    /// Reads one session whatever version wrote it, upgrading older ones.
    fn read(&self, id: &str) -> Result<Session> {
        let mut session: Session = serde_json::from_slice(&fs::read(self.path(id)?)?)?;
        // The file name is authoritative; it is what `delete` removes.
        id.clone_into(&mut session.id);
        if session.version <= Session::VERSION {
            session.upgrade();
        }
        Ok(session)
    }

    /// Writes `session` atomically and updates the index.
    ///
    /// # Errors
    /// An invalid id or any I/O failure.
    pub fn save(&mut self, session: &Session) -> Result<()> {
        write_private(&self.path(&session.id)?, &serde_json::to_vec(session)?)?;
        self.ensure_indexed()?;
        let summary = session.summary();
        match self.index.iter_mut().find(|s| s.id == session.id) {
            Some(entry) => *entry = summary,
            None => self.index.push(summary),
        }
        self.index.sort_by_key(|s| std::cmp::Reverse(s.updated));
        self.write_index()
    }

    /// Case-insensitive search of every session's messages for `query`,
    /// newest sessions first, at most one hit per session. Reads every file,
    /// so run it off the UI thread.
    ///
    /// # Errors
    /// The directory exists but cannot be listed.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let needle = query.trim().to_lowercase();
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut hits = Vec::new();
        if needle.is_empty() {
            return Ok(hits);
        }
        for entry in entries.flatten() {
            let path = entry.path();
            // Only the stories: another file named like one (a note beside
            // it, a half-written copy) would find its story a second time.
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).filter(|id| valid_id(id)) else {
                continue;
            };
            // Unreadable files are skipped; `list` reports them.
            let Ok(session) = self.load(id) else { continue };
            let found = session.messages.iter().find_map(|m| {
                m.content.lines().find(|line| line.to_lowercase().contains(&needle)).map(|line| snippet(line, &needle))
            });
            if let Some(snippet) = found {
                hits.push(SearchHit { session: session.id, title: session.title, snippet, updated: session.updated });
            }
        }
        hits.sort_by_key(|h| std::cmp::Reverse(h.updated));
        hits.truncate(limit);
        Ok(hits)
    }

    /// Pins or unpins session `id` in its file and the index, leaving
    /// when it was last active as it was.
    ///
    /// # Errors
    /// An invalid id, a missing or unreadable file, [`Error::Newer`] for a
    /// session a newer version saved (never saved over), or any I/O failure.
    pub fn set_pinned(&mut self, id: &str, pinned: bool) -> Result<()> {
        let mut session = self.load(id)?;
        if session.pinned == pinned {
            return Ok(());
        }
        session.pinned = pinned;
        self.save(&session)
    }

    /// Deletes sessions' files and their index entries, writing the index
    /// once; deleting a missing session succeeds. Every file is tried: the
    /// first failure is returned once the rest are gone.
    ///
    /// # Errors
    /// An invalid id or any I/O failure other than "not found".
    pub fn delete(&mut self, ids: &[String]) -> Result<()> {
        let mut failed = None;
        let mut gone = HashSet::new();
        for id in ids {
            match self.path(id).and_then(|path| match fs::remove_file(path) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            }) {
                Ok(()) => {
                    gone.insert(id.as_str());
                }
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        self.ensure_indexed()?;
        self.index.retain(|s| !gone.contains(s.id.as_str()));
        self.write_index()?;
        failed.map_or(Ok(()), Err)
    }

    /// Loads the index before the first change, so writing it back never
    /// drops sessions this store has not listed yet.
    fn ensure_indexed(&mut self) -> Result<()> {
        if !self.indexed {
            self.list()?;
        }
        Ok(())
    }

    fn write_index(&self) -> Result<()> {
        let index = Index { version: 1, sessions: self.index.clone() };
        write_private(&self.dir.join(INDEX_FILE), &serde_json::to_vec(&index)?)
    }
}

/// About 90 characters of `line` around the first match of `needle`
/// (already lower-cased), with ellipses where cut.
fn snippet(line: &str, needle: &str) -> String {
    const CONTEXT: usize = 40;
    let chars: Vec<char> = line.trim().chars().collect();
    let lower: Vec<char> = chars.iter().flat_map(|c| c.to_lowercase()).collect();
    let needle: Vec<char> = needle.chars().collect();
    // Case folding can change lengths; fall back to the start if it did.
    let at = if lower.len() == chars.len() {
        lower.windows(needle.len()).position(|w| w == needle.as_slice()).unwrap_or(0)
    } else {
        0
    };
    let start = at.saturating_sub(CONTEXT);
    let end = (at + needle.len() + CONTEXT).min(chars.len());
    let mut out: String = chars[start..end].iter().collect();
    if start > 0 {
        out.insert(0, '…');
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> (PathBuf, SessionStore) {
        // `sessions/` inside a folder of its own, removed afterwards.
        let dir = std::env::temp_dir().join(format!("openrp-{name}-{}", std::process::id())).join("sessions");
        let _ = fs::remove_dir_all(dir.parent().unwrap());
        (dir.clone(), SessionStore::at(dir))
    }

    fn session(id: &str, updated: u64, cost: f64) -> Session {
        let mut reply = StoredMessage::new(Role::Assistant, "hello".into());
        reply.usage = Usage::new(10, 5);
        reply.cost = cost;
        Session {
            version: Session::VERSION,
            id: id.into(),
            title: format!("Title {id}"),
            updated,
            messages: vec![StoredMessage::new(Role::User, "hi".into()), reply],
            ..Session::default()
        }
    }

    #[test]
    fn hostile_token_counts_do_not_overflow() {
        // A server or a story file can claim any count.
        let mut story = session("a", 1, 0.0);
        let huge = Usage { cached_tokens: u64::MAX, cache_write_tokens: u64::MAX, ..Usage::new(u64::MAX, u64::MAX) };
        story.messages[1].usage = huge;
        story.messages[1].swipes = vec![vec![story.messages[1].clone()]];
        story.messages.push(story.messages[1].clone());
        assert_eq!(story.tokens(), u64::MAX);
        assert_eq!((huge + huge).input_tokens, u64::MAX);
        let priced = crate::Model { input_cost_per_million: 1.0, output_cost_per_million: 1.0, ..Default::default() };
        assert!(priced.cost(huge).is_finite());
    }

    #[test]
    fn versions_upgrade_or_stay_closed() {
        let (dir, mut store) = temp_store("versions");
        // A story from before versions counted reviewed messages, not prompts.
        let mut old = session("o1", 1, 0.0);
        old.version = 0;
        old.messages
            .extend([StoredMessage::new(Role::User, "again".into()), StoredMessage::new(Role::Assistant, "ok".into())]);
        old.reviewed = 3;
        store.save(&old).unwrap();
        let upgraded = store.load("o1").unwrap();
        assert_eq!((upgraded.version, upgraded.reviewed), (Session::VERSION, 2), "two prompts were read");

        // One from a newer version is listed, but never opened (or saved over).
        let mut newer = serde_json::to_value(session("n1", 2, 0.0)).unwrap();
        newer["version"] = (Session::VERSION + 1).into();
        newer["future_field"] = "kept".into();
        fs::write(dir.join("n1.json"), newer.to_string()).unwrap();
        let (listed, errors) = SessionStore::at(dir.clone()).list().unwrap();
        assert!(errors.is_empty() && listed.iter().any(|s| s.id == "n1"));
        assert!(matches!(store.load("n1"), Err(Error::Newer { .. })));
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn swiped_replies_still_count() {
        let mut prompt = StoredMessage::new(Role::User, "hi".into());
        let mut old = StoredMessage::new(Role::Assistant, "first".into());
        (old.cost, old.usage) = (0.5, Usage::new(10, 5));
        prompt.swipes = vec![vec![old]];
        let mut reply = StoredMessage::new(Role::Assistant, "second".into());
        (reply.cost, reply.usage) = (0.25, Usage::new(1, 1));
        let s = Session { messages: vec![prompt, reply], ..Session::default() };
        assert!((s.cost() - 0.75).abs() < 1e-12);
        assert_eq!(s.tokens(), 17);
    }

    #[test]
    fn renames_keep_the_old_name() {
        let (mut name, mut aliases) = ("Stranger".to_owned(), Vec::new());
        rename(&mut name, &mut aliases, " Aragorn ");
        assert_eq!((name.as_str(), aliases.as_slice()), ("Aragorn", ["Stranger".to_owned()].as_slice()));
        rename(&mut name, &mut aliases, "Strider");
        assert_eq!(aliases, ["Stranger", "Aragorn"]);
        // Back to an old name: it is no alias any more.
        rename(&mut name, &mut aliases, "stranger");
        assert_eq!(
            (name.as_str(), aliases.as_slice()),
            ("stranger", ["Aragorn".to_owned(), "Strider".to_owned()].as_slice())
        );
        rename(&mut name, &mut aliases, "  ");
        assert_eq!(name, "stranger", "never nameless");
    }

    #[test]
    fn ids_never_repeat() {
        let ids: HashSet<String> = (0..1000).map(|_| new_id()).collect();
        assert_eq!(ids.len(), 1000);
    }

    #[test]
    fn save_list_load_delete() {
        let (dir, mut store) = temp_store("sessions");
        assert_eq!(store.list().unwrap().0.len(), 0);

        let (old, mut new) = (session("a1", 1, 0.5), session("b2", 2, 0.25));
        new.world = Some("w1".into());
        new.cast = vec![CastMember { id: "c1".into(), name: "Katniss".into(), present: true, ..CastMember::default() }];
        new.player = Some(Player { name: "Gale".into(), description: "A hunter.".into(), ..Player::default() });
        store.save(&old).unwrap();
        store.save(&new).unwrap();
        fs::write(dir.join("broken.json"), "{").unwrap();

        // A fresh store (a new app launch) lists from the index alone.
        let mut store = SessionStore::at(dir.clone());
        let (listed, errors) = store.list().unwrap();
        assert_eq!(listed, [new.summary(), old.summary()]);
        assert_eq!(errors.len(), 1, "the broken file is reported, not listed");
        assert_eq!(listed[0].tokens, 15);
        assert_eq!(store.load("b2").unwrap(), new);

        // Pinning is no activity: the order and the time stay.
        store.set_pinned("a1", true).unwrap();
        let listed = SessionStore::at(dir.clone()).list().unwrap().0;
        assert!(listed[1].pinned && listed[1].updated == 1 && !listed[0].pinned);
        assert!(store.load("a1").unwrap().pinned);
        store.set_pinned("a1", false).unwrap();
        assert!(!store.load("a1").unwrap().pinned);

        // A bad id fails, but the others still go, with one index write.
        let doomed = ["a1".to_owned(), "..".to_owned(), "a1".to_owned()];
        assert!(store.delete(&doomed).is_err());
        assert_eq!(SessionStore::at(dir.clone()).list().unwrap().0, [new.summary()]);
        store.delete(&["a1".to_owned()]).unwrap();
        assert!(store.save(&Session { id: "../evil".into(), ..Session::default() }).is_err());
        assert!(store.set_pinned("gone", true).is_err());
        store.delete(&["b2".to_owned()]).unwrap();
        assert!(SessionStore::at(dir.clone()).list().unwrap().0.is_empty());
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn index_heals_from_the_files() {
        let (dir, mut store) = temp_store("index");
        let (kept, edited) = (session("k1", 1, 0.1), session("e2", 2, 0.2));
        store.save(&kept).unwrap();
        store.save(&edited).unwrap();

        // Simulate a crash between writes and outside edits: one file changed
        // without the index, one appeared, and one vanished.
        let mut changed = edited.clone();
        changed.title = "Renamed".into();
        fs::write(dir.join("e2.json"), serde_json::to_vec(&changed).unwrap()).unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
        fs::File::options().write(true).open(dir.join(INDEX_FILE)).unwrap().set_modified(old).unwrap();
        let added = session("n3", 3, 0.3);
        fs::write(dir.join("n3.json"), serde_json::to_vec(&added).unwrap()).unwrap();
        fs::remove_file(dir.join("k1.json")).unwrap();

        let (listed, errors) = SessionStore::at(dir.clone()).list().unwrap();
        assert!(errors.is_empty());
        assert_eq!(listed, [added.summary(), changed.summary()]);

        // A corrupt index is rebuilt rather than trusted.
        fs::write(dir.join(INDEX_FILE), "garbage").unwrap();
        assert_eq!(SessionStore::at(dir.clone()).list().unwrap().0, listed);
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn search_finds_message_text() {
        let (dir, mut store) = temp_store("search");
        let mut s = session("s1", 5, 0.0);
        s.messages.insert(0, StoredMessage::new(Role::User, "first line\nThe Quick brown fox jumps".into()));
        store.save(&s).unwrap();
        store.save(&session("s2", 6, 0.0)).unwrap();
        // A file beside a story, named like it, is not the story again.
        fs::write(dir.join("s1.bak"), "x").unwrap();

        let hits = store.search("quick BROWN", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session, "s1");
        assert_eq!(hits[0].snippet, "The Quick brown fox jumps");
        assert_eq!(store.search("  ", 10).unwrap().len(), 0);
        assert_eq!(snippet(&"x".repeat(100), "xx").chars().last(), Some('…'));
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn tool_results_and_older_casts_load() {
        let mut reply = StoredMessage::new(Role::Assistant, "The arena hums.".into());
        reply.tool_calls.push(ToolResult {
            call: crate::responses::ToolCall {
                call_id: "c1".into(),
                name: "speak".into(),
                arguments: "{}".into(),
                extra: String::new(),
            },
            output: "Spoken.".into(),
        });
        let json = serde_json::to_string(&reply).unwrap();
        assert!(json.contains(r#""call_id":"c1""#) && json.contains(r#""output":"Spoken.""#));
        assert_eq!(serde_json::from_str::<StoredMessage>(&json).unwrap(), reply);

        // Casts saved before members were copies still load.
        let old: CastMember = serde_json::from_str(r#"{"character":"k","present":true}"#).unwrap();
        assert_eq!((old.id.as_str(), old.name.as_str(), old.present), ("k", "", true));
    }

    #[test]
    fn compact_json_for_plain_messages() {
        let json = serde_json::to_string(&StoredMessage::new(Role::User, "hi".into())).unwrap();
        assert_eq!(json, r#"{"role":"user","content":"hi"}"#);
        assert!(valid_id(&new_id()));
    }

    #[test]
    fn a_change_of_mind_is_recorded_alone() {
        let member = |id: &str, mind: &str| CastMember { id: id.into(), mind: mind.into(), ..CastMember::default() };
        let cast = vec![member("a", "Calm."), member("b", "")];
        let after = vec![member("a", "Furious."), CastMember { present: true, ..member("b", "Afraid.") }];
        let change = StoryChange::between(&cast, "", &after, "", &[]).unwrap();
        // Only a's mind changed, so only that is kept; b came in as well.
        assert_eq!(change.minds, [("a".to_owned(), "Calm.".to_owned(), "Furious.".to_owned())]);
        assert_eq!(change.cast.len(), 1);
        let (mut now, mut scene, mut memories) = (after.clone(), String::new(), Vec::new());
        change.undo(&mut now, &mut scene, &mut memories);
        assert_eq!(now, cast);
        change.redo(&mut now, &mut scene, &mut memories);
        assert_eq!(now, after);
    }

    #[test]
    fn story_changes_undo_what_nobody_changed_since() {
        let member =
            |id: &str, present: bool| CastMember { id: id.into(), name: id.into(), present, ..CastMember::default() };
        let cast = vec![member("a", true), member("b", false)];
        // The reply moved b in, added c and set the scene.
        let after = vec![member("a", true), member("b", true), member("c", true)];
        let change = StoryChange::between(&cast, "", &after, "Dusk.", &["b owes a.".to_owned()]).unwrap();
        assert_eq!(change.cast.len(), 2);
        assert!(StoryChange::between(&cast, "x", &cast, "x", &[]).is_none());
        assert!(StoryChange::between(&cast, "x", &cast, "x", &["m".to_owned()]).is_some(), "remembering is a change");

        let (mut undone, mut scene) = (after.clone(), "Dusk.".to_owned());
        let mut memories = vec!["Old.".to_owned(), "b owes a.".to_owned()];
        change.undo(&mut undone, &mut scene, &mut memories);
        assert_eq!((undone, scene.as_str(), memories), (cast.clone(), "", vec!["Old.".to_owned()]));

        // The user moved c out, set the scene and deleted the memory since: those stay.
        let (mut edited, mut scene) =
            (vec![member("a", true), member("b", true), member("c", false)], "Night.".to_owned());
        let mut memories = vec!["Old.".to_owned()];
        change.undo(&mut edited, &mut scene, &mut memories);
        assert_eq!(
            (edited, scene.as_str()),
            (vec![member("a", true), member("b", false), member("c", false)], "Night.")
        );
        assert_eq!(memories, ["Old."]);

        // Redone (a swipe back to the reply), it applies again over what it undid.
        let (mut redone, mut scene, mut memories) = (cast.clone(), String::new(), vec!["Old.".to_owned()]);
        change.redo(&mut redone, &mut scene, &mut memories);
        assert_eq!(
            (redone, scene.as_str(), memories),
            (after.clone(), "Dusk.", vec!["Old.".to_owned(), "b owes a.".to_owned()])
        );
        // Not over what someone changed since.
        let (mut moved, mut scene) = (vec![member("a", true), member("b", true)], "Noon.".to_owned());
        change.redo(&mut moved, &mut scene, &mut Vec::new());
        assert_eq!(
            (moved.len(), scene.as_str()),
            (3, "Noon."),
            "c joins; b was moved in by hand already; the scene stays"
        );

        // A reply that took b out of the story for good: undone, b is back
        // where they stood, as they were; redone, gone again.
        let left = vec![member("a", true)];
        let gone = StoryChange::between(&cast, "", &left, "", &[]).unwrap();
        assert_eq!(gone.removed, [(1, member("b", false))]);
        let mut undone = left.clone();
        gone.undo(&mut undone, &mut String::new(), &mut Vec::new());
        assert_eq!(undone, cast);
        gone.redo(&mut undone, &mut String::new(), &mut Vec::new());
        assert_eq!(undone, left);
        // Not when someone with their id is back already.
        let mut back = vec![member("a", true), member("b", true)];
        gone.undo(&mut back, &mut String::new(), &mut Vec::new());
        assert_eq!(back.len(), 2);

        let mut message = StoredMessage::new(Role::Assistant, String::new());
        message.change = Some(gone);
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<StoredMessage>(&json).unwrap(), message);
    }

    #[test]
    fn chats_preview_their_latest_words() {
        let say = |role, text: &str| StoredMessage::new(role, text.into());
        let mut failed = say(Role::Assistant, "boom");
        failed.failed = true;
        let messages = [say(Role::Assistant, "*waves*  Hi\nthere."), say(Role::User, "Hey!\n/ooc be nice"), failed];
        assert_eq!(preview(messages.iter()), "You: Hey!");
        assert_eq!(preview(messages[..1].iter()), "waves Hi there.");
        assert_eq!(preview([say(Role::User, "/ooc skip")].iter()), "");
        let chat = Session { mode: Mode::Chat, messages: messages.to_vec(), ..Session::default() };
        assert_eq!(chat.summary().preview, "You: Hey!");
        assert!(Session { messages: messages.to_vec(), ..Session::default() }.summary().preview.is_empty());
    }

    #[test]
    fn chats_know_their_partner() {
        let mira =
            CastMember { id: "m".into(), name: "Mira".into(), portrait: "m.png".into(), ..CastMember::default() };
        let story = Session { cast: vec![mira.clone()], ..Session::default() };
        assert!(story.partner().is_none() && story.summary().partner.is_none(), "a story's cast is no partner");
        let chat = Session { mode: Mode::Chat, cast: vec![mira], ..Session::default() };
        let summary = chat.summary();
        assert_eq!((summary.mode, summary.partner.map(|p| p.portrait)), (Mode::Chat, Some("m.png".to_owned())));
        let json = serde_json::to_value(&chat).unwrap();
        assert_eq!(json["mode"], "chat");
        assert!(serde_json::to_value(&story).unwrap().get("mode").is_none(), "a story writes no mode");
        assert_eq!(serde_json::from_value::<Session>(json).unwrap(), chat);
        let unknown: Session = serde_json::from_str(r#"{"mode":"duet"}"#).unwrap();
        assert_eq!(unknown.mode, Mode::Story);
    }

    #[test]
    fn direction_is_kept_only_when_set_and_survives_newer_values() {
        let plain = serde_json::to_value(Session::default()).unwrap();
        assert!(plain.get("direction").is_none(), "the default is not written");
        let directed = Session {
            direction: Direction { creativity: Creativity::Wild, length: Length::Medium, pace: Pace::Slow },
            ..Session::default()
        };
        let json = serde_json::to_value(&directed).unwrap();
        assert_eq!(json["direction"], serde_json::json!({ "creativity": "wild", "pace": "slow" }));
        assert_eq!(serde_json::from_value::<Session>(json).unwrap().direction, directed.direction);
        // A value a newer version wrote reads as the default, not as an unreadable story.
        let newer: Session =
            serde_json::from_str(r#"{"direction":{"creativity":"unhinged","length":"epic"}}"#).unwrap();
        assert_eq!(newer.direction, Direction::default());
    }
}
