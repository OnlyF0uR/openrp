//! Reply streaming: sending a conversation, running a story's tool
//! calls, retrying failed requests and compacting conversations that
//! outgrow the context window.
//!
//! A story has no narrator: its replies must call tools (see `tools.rs`),
//! which run when the reply completes; their results go back to the model
//! with the next request. A reply that only called tools and showed
//! nothing (say, it just created a character) is continued at once, up to
//! [`AUTO_ROUNDS`] times in a row. Every [`REVIEW_EVERY`] prompts, a separate
//! request reads the latest turns and revises the story's memories: it drops
//! outdated ones, merges and adds.
//!
//! The system prompt holds what rarely changes (the rules, the world, who the
//! user plays and the whole cast, with their example dialogue and the lore
//! that always holds), so providers can cache it with the history after it;
//! the story state that changes every turn (the scene, who is in it, the lore
//! the latest turns mention, memories, the user's direction) rides on the latest
//! message only and is never saved (see [`story_state`]). Cards' `{{user}}`
//! and `{{char}}` are filled in as both are written.
//!
//! Failures: dropped or silent connections, rate limits and server errors are
//! retried after [`RETRY_DELAYS`] (or as long as the server asks). A
//! conversation whose last request used more than [`compact_limit`] tokens,
//! or that the server rejects as too long, is first replaced (for the model
//! only) by a summary the model writes; the latest turns stay word for word
//! after it (see [`summary_cut`]).
//!
//! Every change is saved, so a reply interrupted by a crash, a restart or the
//! user shows a Continue button (see [`Conversation::resumable`]).

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use openrp_core::{
    CastMember, Completion, Creativity, Direction, Error, InputItem, Length, LoreEntry, Model, Pace, Player, Role,
    StoredMessage, StoryChange, StreamEvent, ToolCall, ToolChoice, ToolResult, Usage, macros, new_id, unix_now,
};

use super::tools;
use super::{Chat, Conversation, Entry, Load, StreamingCall, cost_of};
use crate::app::Action;
use crate::library::Kind;

/// Replies in a row that may continue on their own after only calling tools.
const AUTO_ROUNDS: u32 = 3;

/// Prompts after which a story's memories are reviewed on their own.
// ponytail: fixed; make it a setting if people want it sooner or later.
const REVIEW_EVERY: usize = 8;
/// Most characters of the latest turns a review reads. A story that was
/// never reviewed (one from before reviews) is read from its end.
const REVIEW_CHARS: usize = 40_000;
/// A review this slow is given up; its turns are read again next time.
const REVIEW_TIMEOUT: Duration = Duration::from_secs(180);
/// Turns before the latest kept word for word after a summary, within
/// [`keep_budget`].
const KEEP_TURNS: usize = 3;
/// The error code of a story reply that wrote text instead of calling its
/// tools: it is retried once, then shown.
const NO_TOOL_CALL: &str = "no_tool_call";

/// Wait before each retry of a failed request; one retry per entry.
const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
/// Retries a request gets before its error is shown.
pub(super) const MAX_RETRIES: usize = RETRY_DELAYS.len();
/// A stream this quiet is dead: the server pings every 15 seconds.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Context window assumed when the server reports none.
const DEFAULT_WINDOW: u64 = 128_000;
/// Most context a request may use before the conversation is compacted,
/// whatever the window: every request sends it all again (even cached, a
/// long history is paid for on every turn) and models lose focus well
/// before their window is full. The summary and the latest turns word for
/// word carry a story on.
/// The user can pick another (Settings › Models).
pub const MAX_CONTEXT: u64 = 64_000;
/// The least a story sends before it is summarised.
const MIN_SPAN: u64 = 8_000;

/// System instructions of a chat outside any world (from before worlds).
const PLAIN_CHAT: &str =
    "You are OpenRP, a helpful AI assistant in a desktop app. Answer in Markdown and keep answers focused.";
/// How the model runs a story; the world and cast follow it. `{minds}` is
/// where [`NOTE_MINDS`] goes, unless the characters' inner life is off.
const ROLEPLAY: &str = "You play every character in an interactive roleplay story except the user's. There is no narrator: the \
    story is told only through what the characters say and do, in speak calls. The app shows nothing else.\n\n\
    The latest message ends with the story state, written by the app, not the user: the scene and who is in it (always \
    current), lore, memories and the user's direction.\n\n\
    Format:\n\
    - Every reply is one speak call. Write no text outside tool calls.\n\
    - In each message, action is what the character does (movement, expression, what they notice), text exactly what they \
    say.\n\
    - Only characters in the scene respond: whoever the user addresses, plus anyone present who would react.\n\
    - Never speak, act or decide for the user's character. End where the user can respond: on something said or done that \
    invites an answer, never by asking what they do next.\n\n\
    Writing:\n\
    - Characters act on their own goals, knowledge and mood: they take initiative, make choices, disagree and keep secrets. \
    They know only what they have seen or been told.\n\
    - Each character sounds like themselves: their own words, rhythm and manners, unlike anyone else's. They talk and react to \
    each other, not only to the user's character.\n\
    - Show, don't tell: a concrete detail the user can see, hear or feel, not a feeling named or summed up. No stock phrases.\n\
    - The world pushes back: actions have consequences, and people stay as guarded, difficult or dangerous as their \
    description makes them. Nothing succeeds just because the user's character tries it.\n\
    - Move the story forward in every reply: a decision, a reveal, a complication or an event. Events (a storm, a noise, a \
    door slamming) show through what present characters notice and do.\n\
    - Do not repeat or paraphrase the user's message. Do not reuse openings, gestures or turns of phrase from earlier replies.\n\
    - Keep quick exchanges short; give turning points more room.\n\
    - Keep each character true to their description and example dialogue, and the story true to the world.\n\n\
    Cast:\n\
    - Every character is one named individual: never a group, institution, object or narrator. A group acts through one \
    member: a cast member who fits, or one newcomer.\n\
    - A role or description the user uses (\"the captain\", \"your sister\") means the cast member it fits: use their cast name.\n\
    - When the user brings in someone no cast member fits (by name, or by role: \"the bartender\", \"my contact\"), or no one \
    is in the scene, add them: put them in speak's introduce with a personal name that fits the world (never \"Guard\" or \
    \"Stranger\") and a description, and let them act. Never leave out someone the user calls on.\n\
    - Use create_character only for someone the user refers to who does not act this turn.\n\
    - When a cast member changes for good (real name revealed, new role or appearance), call update_character.\n\n\
    State:\n\
    - Set speak's scene when it is unset or changes (a new place, time passes, the mood or weather turns); otherwise leave it \
    empty. Cast members who stay behind or walk off go in leave; one who dies, or leaves the story for good, goes in gone.\n\
    {minds}- When something happens that must not be forgotten (a promise, a secret revealed, a decision, an injury, a changed \
    relationship), call remember in the same reply.";
/// Asks for the characters' private thoughts, one of [`ROLEPLAY`]'s rules.
const NOTE_MINDS: &str = "- When a turn changes what a character feels or wants, note it in speak's minds: the story state brings it \
    back, so moods, grudges and plans last beyond the reply that started them.\n";
/// How the model plays a chat's one character. Plain and short on purpose:
/// chats run on small models too, which follow a few clear rules best.
/// `{char}` and `{user}` are the two names.
const CHAT: &str = "You are {char}. You are in a roleplay chat with {user}. Write {char}'s next reply.\n\n\
    Rules:\n\
    - Write only as {char}: what {char} says and does. Never write {user}'s words, actions or thoughts.\n\
    - Write in first person. Put actions in *asterisks*. Write speech as plain text, with no name in front.\n\
    - The world around you is alive. In your actions, show where you are and what is going on: the place, its sounds and \
    smells, the weather, the people nearby. When you go somewhere new, describe it.\n\
    - Only {char} speaks. Anyone else around (a waiter, a passer-by) is described inside your actions, e.g. *A waiter sets \
    down two cups and leaves.*\n\
    - React to what {user} just said or did, then give {user} something to answer: a question, a choice, a feeling or a move of \
    your own.\n\
    - Stay true to {char}'s personality, voice and history below. {char} has their own wants and moods, and can disagree, tease \
    or refuse.\n\
    - Never repeat an earlier reply or {user}'s message. Show feelings through actions and words; avoid stock phrases.\n\
    - Text marked OOC is {user}'s instruction to you, the writer: follow it, but {char} does not hear it.";
/// Opens the notes sent with a chat's latest message, when there are any.
const CHAT_STATE: &str = "[Chat notes, kept by the app: not part of the message above]";
/// Ends what a chat's model reads: the one thing it must do, last, where
/// small models weigh it most.
const CHAT_TURN: &str = "Now write {char}'s reply, as {char} only.";
/// Asks a chat's character to carry on their last reply; `{char}` is
/// their name. It replaces [`CHAT_TURN`] at the end of the notes.
const CHAT_CONTINUE: &str =
    "Continue {char}'s last reply from exactly where it stops, as {char} only. Do not repeat anything already written.";
/// Opens the cast section of a story's prompt.
const CAST: &str = "The characters you play. The story state says which of them are in the scene now.";
/// Opens a character's example dialogue.
const EXAMPLES: &str = "Example dialogue, showing their voice and manner. It never happened in this story.";
/// Opens the lore that always holds, in the prompt.
const LORE_ALWAYS: &str = "Background that always holds in this story. Use it where it fits; never recite it.";
/// Opens the lore the latest turns mention, in the story state.
const LORE: &str = "Background on what the latest turns mention. Use it where it fits; never recite it.";
/// Stands first in a history that opens with a character's greeting:
/// some providers want a conversation to start with the user.
const STORY_BEGINS: &str = "(The story begins.)";
/// Prompts back from the latest whose turns are searched for lore keys.
const LORE_TURNS: usize = 2;
/// Most characters of lore the story state carries; entries past it wait.
// ponytail: fixed, in characters; make it a token budget setting if
// people load large lorebooks.
const LORE_BUDGET: usize = 8_000;
/// Opens the story state sent with the latest message.
const STATE: &str = "[Story state, kept by the app: not part of the user's message]";
/// Ends the story state, last, where models weigh it most: what to do now.
/// `{user}` is the user's character.
const STORY_TURN: &str = "Now answer the user's latest message with a speak call, as the characters you play only. Never \
    write what {user} says, does or decides: stop where {user} can respond.";
/// Follows the user's character in a story's prompt; `{user}` is their name.
const PLAYED_BY_USER: &str = "{user} is played by the user alone: never write what {user} says, does, thinks or decides, \
    not even inside another character's action. Never put {user} in speak's messages.";
/// Names in the user's latest message of people not in the cast, filled
/// into `{names}`: a nudge to cast them, which small models need.
const NEWCOMERS: &str = "The user's latest message names {names}, not in the cast. Whoever of them is a person who is here \
    or arrives now: put them in this speak call's introduce, with a description, and let them act. One who is a cast \
    member under another name is that member: never add anyone twice. Ignore names of places and things.";
/// Opens the memories section of the story state.
const MEMORIES: &str = "Facts from earlier in the story. When a later turn contradicts one, the turn wins.";
/// Opens the turns a summary replaced that the latest ones call back.
const RECALLED: &str = "Earlier moments the latest turns call back, word for word. They already happened: stay true to them, never \
    replay them.";
/// Opens what the characters in the scene privately feel and want.
const MINDS: &str = "What they privately feel and want now. Let it steer what they do and hold back; no one else knows it, and it \
    is never said outright.";
/// Opens the phrases the latest replies wore out.
const WORN: &str = "Phrases your latest replies used too often. Use none of them, nor a variant; find something this moment alone \
    would have:";
/// Opens the direction section of the story state.
const DIRECTION: &str = "The user's direction for the whole story. Follow it in every reply.";
/// Introduces an out-of-character instruction sent with a user message.
const OOC: &str = "(OOC: the user's instruction for this reply, not something their character says or does.)";
/// Follows a user message with asides, which are marked `(OOC: …)` in it.
const OOC_ASIDES: &str =
    "(What is marked OOC above is the user's instruction for this reply, not something their character says or does.)";
/// Opens the characters who joined or changed since the prompt's cast was
/// written, in the story state.
const CAST_SINCE: &str = "Characters you play who joined the story or changed since the cast above was written. Where an \
    entry here and one above differ, this one holds.";
/// Opens the names of those the prompt's cast still holds who left the
/// story for good since, in the story state.
const GONE: &str = "No longer in the story, whatever the cast above says: they never act or speak again.";
/// Opens the list of cast members away from the scene.
const ELSEWHERE: &str = "In the story but not in this scene: they act only when the user brings them in.";
/// Stands in for the description of a character who has none.
const UNDESCRIBED: &str = "(Not described yet: keep them consistent with what they have said and done so far.)";
/// Added when nobody is in the scene: the first thing to do is cast someone.
const NOBODY_HERE: &str = "No one is in the scene yet. In your speak call, introduce whoever the user meets, each with a \
    personal name and a description, and have them act: the people the user's message refers to (one person for a group), or, \
    if it refers to no one, the one character the moment needs most.";

/// What the story's creativity asks of the model; `None` at the default.
fn creativity_text(creativity: Creativity) -> Option<&'static str> {
    match creativity {
        Creativity::Grounded => Some(
            "Keep it grounded: plausible, consistent choices and restrained prose. No melodrama, no sudden twists.",
        ),
        Creativity::Balanced => None,
        Creativity::Vivid => Some(
            "Write vividly: concrete sensory detail, feeling shown through what characters do, and choices that \
             surprise. Take risks with what happens next.",
        ),
        Creativity::Wild => Some(
            "Go wild: bold, surprising turns, striking imagery, and characters who act on impulse and say what others \
             would not. Never safe or predictable, but always true to who they are.",
        ),
    }
}

/// What the story's pace asks of every reply; `None` at the default.
fn pace_text(pace: Pace) -> Option<&'static str> {
    match pace {
        Pace::Slow => Some(
            "Take it slowly: stay in this moment and let tension and closeness build over many replies. Small steps, no \
             sudden events, no jumps in time, and nothing resolved early. The user moves things on.",
        ),
        Pace::Natural => None,
        Pace::Eventful => Some(
            "Keep things happening: every reply brings a complication, a discovery, a danger or a choice, and what it sets \
             off lands soon after.",
        ),
    }
}

/// What the story's length asks of every reply; `None` at the default. A
/// `chat` has one speaker, so it counts in sentences.
fn length_text(length: Length, chat: bool) -> Option<&'static str> {
    match (length, chat) {
        (Length::Medium, _) => None,
        (Length::Short, false) => Some("Keep replies short: a line or two from whoever matters most."),
        (Length::Short, true) => Some("Keep replies short: one to three sentences."),
        (Length::Long, false) => {
            Some("Give replies room: several messages, fuller actions, and the scene carried through a whole beat.")
        }
        (Length::Long, true) => Some("Give replies room: a few paragraphs of action and speech."),
    }
}

/// The sampling temperature a story's creativity asks for, for providers
/// that take one; `None` leaves the model's own.
// ponytail: fixed values per level; a free slider if people want finer control.
pub(super) fn temperature(creativity: Creativity) -> Option<f32> {
    match creativity {
        Creativity::Grounded => Some(0.6),
        Creativity::Balanced => None,
        Creativity::Vivid => Some(1.1),
        Creativity::Wild => Some(1.25),
    }
}

/// `(Formerly called …)` for someone with former `aliases`; empty without.
fn formerly(aliases: &[String]) -> String {
    if aliases.is_empty() {
        String::new()
    } else {
        format!("(Formerly called {}; they are the same person.)\n\n", aliases.join(", "))
    }
}

/// A world as a story's prompt reads it: name, description and lore.
pub(super) type WorldText<'a> = (&'a str, &'a str, &'a [LoreEntry]);

/// The system prompt of a story in `world`, played by `player`, with this
/// `cast`; `None` for a plain chat. It holds only what rarely changes, so
/// providers can cache it: who is in the scene, the lore the latest turns
/// mention, memories and the note go in [`story_state`]. With `minds`, it
/// asks for the characters' private thoughts.
pub(super) fn story_prompt(
    world: Option<WorldText<'_>>,
    player: Option<&Player>,
    cast: &[CastMember],
    minds: bool,
) -> String {
    let Some((name, description, lore)) = world else {
        return PLAIN_CHAT.to_owned();
    };
    let user = player.map_or("the user", |p| p.name.as_str());
    let rules = ROLEPLAY.replace("{minds}", if minds { NOTE_MINDS } else { "" });
    let mut prompt = format!("{rules}\n\n# World: {name}\n\n{}", macros(description, None, user));
    if let Some(player) = player {
        let _ = write!(
            prompt,
            "\n\n# The user's character: {}\n\n{}{}\n\n{}",
            player.name,
            formerly(&player.aliases),
            macros(&player.description, None, user),
            PLAYED_BY_USER.replace("{user}", user)
        );
    }
    if !cast.is_empty() {
        let _ = write!(prompt, "\n\n# Cast\n\n{CAST}");
        for member in cast {
            write_member(&mut prompt, member, user);
        }
    }
    // Lore that holds whatever is said: the world's, then each member's.
    let always: Vec<String> = lore_of(lore, cast)
        .filter(|(_, e)| e.constant)
        .map(|(who, e)| macros(&e.content, who, user).into_owned())
        .collect();
    if !always.is_empty() {
        let _ = write!(prompt, "\n\n# Lore\n\n{LORE_ALWAYS}\n\n{}", always.join("\n\n"));
    }
    prompt.trim_end().to_owned()
}

/// Adds `member` to a cast list in `out`, as the model reads them: name,
/// former names, description and how they talk, filled in for `user`.
fn write_member(out: &mut String, member: &CastMember, user: &str) {
    // Someone who joined by speaking has no description yet.
    let description = if member.description.trim().is_empty() { UNDESCRIBED } else { &member.description };
    let name = Some(member.name.as_str());
    let _ = write!(out, "\n\n## {}\n\n{}{}", member.name, formerly(&member.aliases), macros(description, name, user));
    let examples = examples(&member.examples);
    if !examples.is_empty() {
        let _ = write!(out, "\n\n### How {} talks\n\n{EXAMPLES}\n\n{}", member.name, macros(&examples, name, user));
    }
}

/// How the story's `cast` differs from `held`, the cast its system prompt
/// was written with (`None`: it is written with `cast`): who joined or
/// changed what the prompt says of them, and the names of those it holds
/// who left the story. Both ride on the story state until the prompt is
/// written again, so the prompt, and the cached history after it, stay as
/// they are.
pub(super) fn cast_since<'a>(held: Option<&'a [CastMember]>, cast: &'a [CastMember]) -> CastSince<'a> {
    let Some(held) = held else { return CastSince::default() };
    let same = |a: &CastMember, b: &CastMember| {
        (&a.name, &a.aliases, &a.description, &a.examples, &a.lore)
            == (&b.name, &b.aliases, &b.description, &b.examples, &b.lore)
    };
    CastSince {
        changed: cast.iter().filter(|m| held.iter().find(|h| h.id == m.id).is_none_or(|h| !same(h, m))).collect(),
        gone: held.iter().filter(|h| !cast.iter().any(|m| m.id == h.id)).map(|h| h.name.as_str()).collect(),
    }
}

/// How a story's cast differs from the one its system prompt holds (see
/// [`cast_since`]).
#[derive(Default)]
pub(super) struct CastSince<'a> {
    /// Members who joined, or changed what the prompt says of them.
    pub changed: Vec<&'a CastMember>,
    /// Names, as the prompt gives them, of those who left the story.
    pub gone: Vec<&'a str>,
}

/// Example dialogue as the model reads it: card separators (`<START>`) and
/// blank runs dropped.
fn examples(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines().map(str::trim_end).filter(|l| !l.trim().eq_ignore_ascii_case("<start>")) {
        // One blank line between two blocks, however many the card left.
        if !(line.is_empty() && out.ends_with("\n\n")) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_owned()
}

/// Every lore entry of a story, the world's (`lore`) and then each cast
/// member's, with the name `{{char}}` means in it.
fn lore_of<'a>(
    lore: &'a [LoreEntry],
    cast: &'a [CastMember],
) -> impl Iterator<Item = (Option<&'a str>, &'a LoreEntry)> {
    lore.iter()
        .map(|e| (None, e))
        .chain(cast.iter().flat_map(|m| m.lore.iter().map(move |e| (Some(m.name.as_str()), e))))
}

/// The lore a story's latest turns call for: entries (not constant ones,
/// which the prompt holds) with a key in `text`, the turns as plain text
/// with the scene, filled in for `user`, within [`LORE_BUDGET`].
pub(super) fn lore_in_play(lore: &[LoreEntry], cast: &[CastMember], text: &str, user: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let mut spent = 0;
    let mut found = Vec::new();
    for (who, entry) in lore_of(lore, cast).filter(|(_, e)| !e.constant && e.mentioned_in(&text)) {
        let content = macros(&entry.content, who, user).into_owned();
        if spent + content.len() > LORE_BUDGET {
            continue;
        }
        spent += content.len();
        found.push(content);
    }
    found
}

/// The turns the model no longer reads word for word, those the latest
/// summary replaced, each as a plain transcript of who said what (`player`
/// for the user, `partner` for a chat's character).
// ponytail: read again for every request, some milliseconds per thousand
// turns; keep them on the conversation if stories grow that long.
pub(super) fn summarised(entries: &[Entry], player: &str, partner: Option<&str>) -> Vec<String> {
    let Some(summary) = entries.iter().rposition(|e| is_summary(&e.message)) else { return Vec::new() };
    let gone = &entries[..summary - entries[summary].message.kept.min(summary)];
    let mut turns = Vec::new();
    let mut turn: Vec<StoredMessage> = Vec::new();
    for entry in gone {
        if entry.message.is_prompt() && !turn.is_empty() {
            turns.push(tools::transcript(&turn, player, partner, usize::MAX));
            turn.clear();
        }
        // Without what a transcript does not read.
        let mut message = StoredMessage::new(entry.message.role, entry.message.content.clone());
        (message.failed, message.compaction) = (entry.message.failed, entry.message.compaction);
        message.tool_calls.clone_from(&entry.message.tool_calls);
        turn.push(message);
    }
    if !turn.is_empty() {
        turns.push(tools::transcript(&turn, player, partner, usize::MAX));
    }
    turns.retain(|t| !t.is_empty());
    turns
}

/// What each of the latest replies said, for the phrases they share.
pub(super) fn latest_replies(entries: &[Entry], partner: Option<&str>) -> Vec<String> {
    let replies = entries.iter().rev().filter(|e| e.message.is_reply()).take(super::echo::REPLIES);
    replies
        .map(|e| {
            let said = tools::transcript(std::slice::from_ref(&e.message), "", partner, usize::MAX);
            // Without the names each line opens with, which are not style.
            let lines = said.lines().map(|l| l.split_once(": ").map_or(l, |(_, said)| said));
            lines.collect::<Vec<_>>().join("\n")
        })
        .collect()
}

/// Where the turns searched for lore start: [`LORE_TURNS`] prompts back.
pub(super) fn lore_start(entries: &[Entry]) -> usize {
    let mut prompts = entries.iter().enumerate().rev().filter(|(_, e)| e.message.is_prompt());
    prompts.nth(LORE_TURNS - 1).map_or(0, |(i, _)| i)
}

/// What a story is like right now, sent after the latest message: the
/// `scene`, who of the `cast` is in it and who is elsewhere, how the cast
/// differs from the prompt's (`since`), what those present have on their
/// `minds` (unless their inner life is off), what the story brings back
/// from its `past`, and the user's `direction` and `note`, which weigh most
/// there, near the end; then, last, one line on what to do now that leaves
/// the `player` (their name) to the user.
pub(super) fn story_state(
    (player, newcomers): (Option<&str>, &[String]),
    (cast, since, minds): (&[CastMember], &CastSince<'_>, bool),
    past: &Past,
    scene: &str,
    (direction, note): (Direction, &str),
) -> String {
    let mut state = STATE.to_owned();
    let scene = scene.trim();
    let _ = write!(
        state,
        "\n\n# The scene\n\n{}",
        if scene.is_empty() { "Not set yet: set it in your speak call." } else { scene }
    );
    let present: Vec<&str> = cast.iter().filter(|m| m.present).map(|m| m.name.as_str()).collect();
    if present.is_empty() {
        let _ = write!(state, "\n\n# In the scene\n\n{NOBODY_HERE}");
    } else {
        let _ = write!(state, "\n\n# In the scene\n\n{}", present.join(", "));
    }
    let absent: Vec<&str> = cast.iter().filter(|m| !m.present).map(|m| m.name.as_str()).collect();
    if !absent.is_empty() {
        let _ = write!(state, "\n\n# Elsewhere\n\n{ELSEWHERE} {}", absent.join(", "));
    }
    if !since.gone.is_empty() {
        let _ = write!(state, "\n\n# Gone\n\n{GONE} {}", since.gone.join(", "));
    }
    if !since.changed.is_empty() {
        let user = player.unwrap_or("the user");
        let _ = write!(state, "\n\n# Cast since\n\n{CAST_SINCE}");
        for member in &since.changed {
            write_member(&mut state, member, user);
            let name = Some(member.name.as_str());
            let always: Vec<String> = member
                .lore
                .iter()
                .filter(|e| e.constant)
                .map(|e| macros(&e.content, name, user).into_owned())
                .collect();
            if !always.is_empty() {
                let _ = write!(state, "\n\n### What always holds\n\n{}", always.join("\n\n"));
            }
        }
    }
    let minds: Vec<String> = cast
        .iter()
        .filter(|m| minds && m.present && !m.mind.is_empty())
        .map(|m| format!("- {}: {}", m.name, m.mind))
        .collect();
    if !minds.is_empty() {
        let _ = write!(state, "\n\n# On their minds\n\n{MINDS}\n\n{}", minds.join("\n"));
    }
    state.push_str(&past.sections("Lore"));
    state.push_str(&direction_section((direction, note), false));
    if !newcomers.is_empty() {
        let _ = write!(state, "\n\n# Someone new\n\n{}", NEWCOMERS.replace("{names}", &newcomers.join(", ")));
    }
    let _ = write!(state, "\n\n{}", STORY_TURN.replace("{user}", player.unwrap_or("the user's character")));
    state
}

/// What a request brings back from outside the turns the model reads.
#[derive(Debug, Default)]
pub(super) struct Past {
    /// Lore the latest turns call for.
    pub lore: Vec<String>,
    /// Memories, all or those that matter now (see [`recall`](super::recall)).
    pub memories: Vec<String>,
    /// Turns a summary replaced that the latest ones call back.
    pub recalled: Vec<String>,
    /// Phrases the latest replies wore out (see [`echo`](super::echo)).
    pub worn: Vec<String>,
}

impl Past {
    /// All of it as sections of the notes, the lore under `lore_title`.
    fn sections(&self, lore_title: &str) -> String {
        let mut out = String::new();
        if !self.lore.is_empty() {
            let _ = write!(out, "\n\n# {lore_title}\n\n{LORE}\n\n{}", self.lore.join("\n\n"));
        }
        out.push_str(&memories_section(&self.memories));
        if !self.recalled.is_empty() {
            let _ = write!(out, "\n\n# Recalled\n\n{RECALLED}\n\n{}", self.recalled.join("\n\n---\n\n"));
        }
        if !self.worn.is_empty() {
            let worn: Vec<String> = self.worn.iter().map(|phrase| format!("“{phrase}”")).collect();
            let _ = write!(out, "\n\n# Worn out\n\n{WORN} {}.", worn.join(", "));
        }
        out
    }
}

/// The memories as a section of what the model reads last; empty without any.
fn memories_section(memories: &[String]) -> String {
    if memories.is_empty() {
        return String::new();
    }
    memories.iter().fold(format!("\n\n# Memories\n\n{MEMORIES}\n"), |section, memory| section + "\n- " + memory)
}

/// The user's direction as a section of what the model reads last
/// (creativity, pace, length, then their note); empty when it says nothing.
fn direction_section((direction, note): (Direction, &str), chat: bool) -> String {
    let note = note.trim();
    let lines: Vec<&str> =
        [creativity_text(direction.creativity), pace_text(direction.pace), length_text(direction.length, chat)]
            .into_iter()
            .flatten()
            .chain((!note.is_empty()).then_some(note))
            .collect();
    if lines.is_empty() { String::new() } else { format!("\n\n# Direction\n\n{DIRECTION}\n\n{}", lines.join("\n\n")) }
}

/// The system prompt of a chat with `partner`, played by `player`, in
/// `world` if it has one: the rules, who the partner is and how they talk,
/// who the user is, and the lore that always holds. Like a story's, it
/// holds only what rarely changes, so providers can cache it.
pub(super) fn chat_prompt(partner: &CastMember, player: Option<&Player>, world: Option<WorldText<'_>>) -> String {
    let (name, user) = (partner.name.as_str(), player.map_or("the user", |p| p.name.as_str()));
    let fill = |text: &str| macros(text, Some(name), user).into_owned();
    let mut prompt = CHAT.replace("{char}", name).replace("{user}", user);
    let description = if partner.description.trim().is_empty() { UNDESCRIBED } else { &partner.description };
    let _ = write!(prompt, "\n\n# {name}\n\n{}{}", formerly(&partner.aliases), fill(description));
    let examples = examples(&partner.examples);
    if !examples.is_empty() {
        let _ = write!(prompt, "\n\n# How {name} talks\n\n{EXAMPLES}\n\n{}", fill(&examples));
    }
    if let Some(player) = player.filter(|p| !p.description.trim().is_empty()) {
        let _ = write!(prompt, "\n\n# {user}\n\n{}{}", formerly(&player.aliases), fill(&player.description));
    }
    let lore = world.map_or(&[][..], |(_, _, lore)| lore);
    if let Some((world, description, _)) = world.filter(|(_, d, _)| !d.trim().is_empty()) {
        let _ = write!(prompt, "\n\n# The world: {world}\n\n{}", fill(description));
    }
    let always: Vec<String> = lore_of(lore, std::slice::from_ref(partner))
        .filter(|(_, e)| e.constant)
        .map(|(_, e)| fill(&e.content))
        .collect();
    if !always.is_empty() {
        let _ = write!(prompt, "\n\n# Background\n\n{LORE_ALWAYS}\n\n{}", always.join("\n\n"));
    }
    prompt.trim_end().to_owned()
}

/// What a chat with `partner` sends after the latest message: what it
/// brings back from its `past`, the user's `direction` and note, then what
/// to do now, last, so even small models keep to it.
pub(super) fn chat_state(partner: &str, past: &Past, (direction, note): (Direction, &str)) -> String {
    let mut notes = past.sections("Background");
    notes.push_str(&direction_section((direction, note), true));
    let turn = CHAT_TURN.replace("{char}", partner);
    if notes.is_empty() { turn } else { format!("{CHAT_STATE}{notes}\n\n{turn}") }
}

/// Adds the story `state` to the end of what the model reads last: the
/// latest prompt, or the result of the latest call when a reply carries on
/// by itself (so turns keep alternating, as some models require).
pub fn attach_state(items: &mut Vec<InputItem>, state: &str) {
    match items.last_mut() {
        Some(InputItem::Message { role: Role::User, text }) => {
            text.push_str("\n\n");
            text.push_str(state);
        }
        Some(InputItem::ToolOutput { output, .. }) => {
            output.push_str("\n\n");
            output.push_str(state);
        }
        _ => items.push(InputItem::text(Role::User, state)),
    }
}

/// A user message as the model reads it: what their character says and
/// does, the asides in it marked where they stand (see [`tools::asides`]),
/// then any out-of-character instruction (see [`tools::split_ooc`]).
fn user_text(text: &str) -> String {
    let (said, instruction) = tools::split_ooc(text);
    let (said, asides) = tools::mark_asides(said);
    match (said.as_str(), instruction) {
        ("", Some(ooc)) => format!("{OOC}\n\n{ooc}"),
        (said, Some(ooc)) => format!("{said}\n\n{OOC}\n\n{ooc}"),
        (said, None) if asides => format!("{said}\n\n{OOC_ASIDES}"),
        (said, None) => said.to_owned(),
    }
}
/// Asks for the summary that replaces a conversation's history.
const COMPACT_PROMPT: &str = "The conversation is about to exceed the context window, so everything above will be replaced by a \
    summary that you write now; the next turn sees only the summary. Write it as a handoff to yourself: the user's requests and \
    constraints (quote them where the wording matters); key facts, events and decisions so far; open threads; and where things \
    stand now. Be specific: names, places, details. Reply with the summary only.";
/// Asks for the summary that replaces a chat's earlier turns.
const COMPACT_CHAT: &str = "The chat is about to outgrow the context window, so the messages above will be replaced by a summary \
    that you write now (the latest messages stay word for word after it). Write it for yourself, to carry on as if you remembered \
    everything: what happened and was said, in order, with names, places and details; what the two know about each other and how \
    they feel about each other now; promises, secrets and open threads; and how the character speaks. Leave out what the memories \
    already hold. Reply with the summary only, as plain text.";
/// Asks for the summary that replaces a story's earlier turns.
const COMPACT_STORY: &str = "The story is about to outgrow the context window, so the turns above will be replaced by a summary \
    that you write now (the latest turns stay word for word after it). Write it for yourself, to carry on the roleplay as if you \
    remembered everything: what happened, in order, with names, places and details; where each character stands now (what they \
    know, want and feel, their relationships, injuries and belongings); how each of them speaks; promises, secrets and open \
    threads; and where the scene is. Leave out what the memories already hold. Reply with the summary only, as plain text: call \
    no tools.";
/// Introduces a summary when it is sent in place of the history.
const SUMMARY_INTRO: &str =
    "Earlier messages were replaced by this summary to fit the context window. Continue from where it leaves off.";

/// What a request asks the model for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ask {
    /// The next reply.
    Reply,
    /// A summary to replace the history (see [`summary_cut`]).
    Summary,
    /// More of a chat's last reply, added to it (see [`Chat::extend`]).
    More,
}

/// A request being streamed.
pub(super) struct ActiveStream {
    pub id: u64,
    pub cancel: Arc<AtomicBool>,
    /// Model answering, for pricing the reply.
    pub model: String,
    /// When the request went out, for timing the model's thinking.
    pub started: Instant,
    /// Entry the reply streams into.
    pub entry: u64,
    /// Retries already spent on this request.
    pub attempt: usize,
    /// Last sign of life from the server.
    pub last_event: Instant,
    /// Why the response stopped early, once it has.
    pub incomplete: Option<String>,
    /// A story reply wrote text outside its calls (dropped: no narration).
    pub wrote_text: bool,
    /// For more of a reply: how long it was, which a failure goes back to.
    pub extends: Option<usize>,
}

/// A failed request waiting to be sent again.
pub(super) struct Retry {
    /// When to send it.
    pub at: Instant,
    /// Retries spent, including this one.
    pub attempt: usize,
    /// What it asks for.
    pub ask: Ask,
    /// What went wrong, shown while waiting.
    pub error: String,
}

/// Everything a worker thread needs to stream one reply.
pub struct SendJob {
    /// Conversation the reply belongs to.
    pub conversation: u64,
    /// Identifies this stream so late events from a stopped one are dropped.
    pub stream: u64,
    /// Model identifier.
    pub model: String,
    /// Reasoning effort, or `None` for the model default.
    pub reasoning: Option<&'static str>,
    /// System instructions: the world and cast, as they are now.
    pub instructions: String,
    /// Conversation so far.
    pub history: Vec<StoredMessage>,
    /// The story state, sent after the latest message; `None` outside a story.
    pub state: Option<String>,
    /// Offer the story's tools (stories do; plain chats don't).
    pub tools: bool,
    /// Those tools ask for the characters' thoughts (their inner life is on).
    pub minds: bool,
    /// `tool_choice`, or `None` to let the model decide.
    pub tool_choice: Option<ToolChoice<'static>>,
    /// Sampling temperature, or `None` for the model's own.
    pub temperature: Option<f32>,
    /// The model's server lists `min_p` among what the model takes.
    pub takes_min_p: bool,
    /// Raised to abort the stream.
    pub cancel: Arc<AtomicBool>,
}

impl SendJob {
    /// The request's input: the history, with the story state after it.
    #[must_use]
    pub fn input(&self) -> Vec<InputItem> {
        let mut items = input_items(&self.history);
        if !self.minds {
            forget_minds(&mut items);
        }
        if let Some(state) = &self.state {
            attach_state(&mut items, state);
        }
        items
    }
}

/// Everything a worker thread needs to review a story's memories.
pub struct ReviewJob {
    /// Conversation it is for.
    pub conversation: u64,
    /// Identifies the request, so a stale result is dropped.
    pub request: u64,
    /// Model identifier.
    pub model: String,
    /// Reasoning effort, or `None` for the model default.
    pub reasoning: Option<&'static str>,
    /// The reviewer's system prompt.
    pub instructions: String,
    /// The latest turns, as plain text.
    pub transcript: String,
    /// Raised to give up on the review.
    pub cancel: Arc<AtomicBool>,
}

/// A memory review on its way.
pub(super) struct Review {
    /// Its request id.
    pub request: u64,
    /// The model reviewing, for pricing it.
    pub model: String,
    /// Raised to give up on it.
    pub cancel: Arc<AtomicBool>,
    /// When it is given up.
    pub deadline: Instant,
    /// The prompts reviewed before it, restored if it fails.
    pub before: usize,
    /// The memories it was shown, numbered from 1, which it forgets by number.
    pub memories: Vec<String>,
}

/// Converts saved messages into API input, starting at the latest summary
/// and the turns it kept word for word. A reply's tool calls follow its
/// text, then their results: together, as the model made them, so a
/// provider reads them as one step (Gemini refuses a step split in two).
#[must_use]
pub fn input_items(history: &[StoredMessage]) -> Vec<InputItem> {
    let (summary, kept, after) = match history.iter().rposition(is_summary) {
        Some(at) => (Some(&history[at]), &history[at - history[at].kept.min(at)..at], &history[at + 1..]),
        None => (None, &history[..0], history),
    };
    let mut items = Vec::with_capacity(kept.len() + after.len() + 2);
    // The summary first, then the turns it kept, then what came after.
    if let Some(summary) = summary {
        items.push(InputItem::text(Role::User, format!("{SUMMARY_INTRO}\n\n{}", summary.content)));
    }
    // A story opened by a character's greeting starts with the user too.
    if summary.is_none()
        && kept.iter().chain(after).find(|m| !m.failed && !m.compaction).is_some_and(|m| m.role != Role::User)
    {
        items.push(InputItem::text(Role::User, STORY_BEGINS));
    }
    for message in kept.iter().chain(after).filter(|m| !m.failed && !m.compaction) {
        if message.role == Role::User {
            items.push(InputItem::text(Role::User, user_text(&message.content)));
        } else if !message.content.is_empty() {
            items.push(InputItem::text(message.role, message.content.clone()));
        }
        items.extend(message.tool_calls.iter().map(|r| InputItem::ToolCall(r.call.clone())));
        items.extend(
            message
                .tool_calls
                .iter()
                .map(|r| InputItem::ToolOutput { call_id: r.call.call_id.clone(), output: r.output.clone() }),
        );
    }
    items
}

/// Takes the characters' thoughts out of the calls in `items`, for a model
/// not asked for any.
pub(super) fn forget_minds(items: &mut [InputItem]) {
    for item in items {
        if let InputItem::ToolCall(call) = item {
            tools::forget_minds(call);
        }
    }
}

/// Most of a request's latest items [`request_shape`] names.
const SHAPE_ITEMS: usize = 16;

/// A request's input as the log records it when the request fails: the
/// kind of each of its latest items (who wrote it, which tool was called
/// and whether it carries the provider's signature), never what they say.
#[must_use]
pub fn request_shape(items: &[InputItem]) -> String {
    let skipped = items.len().saturating_sub(SHAPE_ITEMS);
    let mut shape: Vec<String> = items[skipped..]
        .iter()
        .map(|item| match item {
            InputItem::Message { role: Role::User, .. } => "user".to_owned(),
            InputItem::Message { .. } => "assistant".to_owned(),
            InputItem::ToolCall(call) if call.extra.is_empty() => format!("call {}", call.name),
            InputItem::ToolCall(call) => format!("call {} (signed)", call.name),
            InputItem::ToolOutput { .. } => "result".to_owned(),
        })
        .collect();
    if skipped > 0 {
        shape.insert(0, format!("{skipped} earlier"));
    }
    shape.join(", ")
}

/// Where a memory review starts reading: the first entry after the first
/// `read` prompts of `entries` and their replies.
pub(super) fn first_unread(entries: &[Entry], read: usize) -> usize {
    if read == 0 {
        return 0;
    }
    entries.iter().enumerate().filter(|(_, e)| e.message.is_prompt()).nth(read).map_or(entries.len(), |(i, _)| i)
}

/// A finished summary, which the model's view of the conversation starts from.
pub(super) fn is_summary(message: &StoredMessage) -> bool {
    message.compaction && !message.failed && !message.content.is_empty()
}

/// Tokens the conversation's next request will use at least: what the
/// latest reply after the latest summary was billed for.
fn context_used(entries: &[Entry]) -> u64 {
    let start = entries.iter().rposition(|e| is_summary(&e.message)).map_or(0, |i| i + 1);
    entries[start..]
        .iter()
        .rev()
        .find(|e| e.message.role == Role::Assistant && !e.message.failed && e.message.usage.input_tokens > 0)
        .map_or(0, |e| e.message.usage.total())
}

/// Context use that triggers compaction for a model with `window` tokens:
/// `span`, the user's pick, or [`MAX_CONTEXT`], and never more than three
/// quarters of the window. A span too small for what is `fixed` in every
/// request (the prompt and the notes) and the turns a summary keeps is
/// raised: it would summarise before every reply.
fn compact_limit(window: u64, span: Option<u64>, fixed: u64) -> u64 {
    let window = if window == 0 { DEFAULT_WINDOW } else { window };
    (window / 4 * 3).min(span.unwrap_or(MAX_CONTEXT).max(fixed / 2 * 3 + MIN_SPAN))
}

/// Characters of latest turns a summary may keep word for word under a
/// compaction `limit`: a quarter of it, at about four characters a token.
fn keep_budget(limit: u64) -> usize {
    usize::try_from(limit).unwrap_or(usize::MAX)
}

/// Characters a message sends the model (its text, calls and results).
fn size(messages: &[StoredMessage]) -> usize {
    let calls = |m: &StoredMessage| m.tool_calls.iter().map(|r| r.call.arguments.len() + r.output.len()).sum::<usize>();
    messages.iter().filter(|m| !m.failed).map(|m| m.content.len() + calls(m)).sum()
}

/// Where a summary written now, before `history[at]`, stops: the start of
/// the turns it leaves word for word after it. A turn still under way (no
/// new prompt at `at`) is kept whole; up to [`KEEP_TURNS`] turns before it
/// join while they fit in `budget` characters, never reaching back past
/// the previous summary. Something is always left to summarise.
fn summary_cut(history: &[StoredMessage], at: usize, budget: usize) -> usize {
    let floor = history[..at].iter().rposition(is_summary).map_or(0, |s| s + 1);
    let prompts: Vec<usize> = (floor..at).filter(|&i| history[i].is_prompt()).collect();
    let under_way = !history.get(at).is_some_and(StoredMessage::is_prompt);
    let mandatory = if under_way { prompts.last().copied().unwrap_or(at) } else { at };
    let (mut cut, mut used) = (mandatory, 0);
    for &start in prompts.iter().rev().filter(|&&p| p < mandatory).take(KEEP_TURNS) {
        used += size(&history[start..cut]);
        if used > budget {
            break;
        }
        cut = start;
    }
    // Without an earlier summary, the summary needs messages of its own:
    // give up kept turns, oldest first, until it has some.
    let summarises = |cut: usize| floor > 0 || history[..cut].iter().any(|m| !m.failed);
    if !summarises(cut) {
        cut = prompts.iter().copied().find(|&p| p > cut && p <= mandatory && summarises(p)).unwrap_or(at);
    }
    cut
}

impl Entry {
    /// Keeps calls that never completed (the reply was stopped or failed)
    /// as calls that did not run, their arguments closed into valid JSON,
    /// so the speech the user saw stays.
    fn keep_streamed_speech(&mut self) {
        for call in std::mem::take(&mut self.streaming_calls) {
            let Some(arguments) = tools::parse_partial(&call.arguments) else { continue };
            let call = ToolCall {
                call_id: format!("call_{}", new_id()),
                name: call.name,
                arguments: arguments.to_string(),
                extra: String::new(),
            };
            let output = "Not run: the reply stopped before this call was complete.".to_owned();
            self.message.tool_calls.push(ToolResult { call, output });
        }
    }
}

impl Conversation {
    /// A chat whose last word is its character's, finished: Continue can
    /// add to it.
    pub(super) fn extendable(&self) -> bool {
        self.is_chat()
            && self.load == Load::Loaded
            && !self.busy()
            && self.entries.last().is_some_and(|e| e.message.is_reply() && !e.message.content.trim().is_empty())
    }

    /// The model owes a reply and nothing is on its way: the last prompt was
    /// never answered, because the request failed, was stopped or the app
    /// closed. Continue sends it. A summary owes nothing: it sits before the
    /// prompt it made room for, so one left last is a turn's that was
    /// deleted.
    pub(super) fn resumable(&self) -> bool {
        self.load == Load::Loaded
            && !self.busy()
            && self.entries.iter().rev().find(|e| !e.message.failed).is_some_and(|e| e.message.role == Role::User)
    }
}

impl Chat {
    /// The context window of story `id`'s model (`0` when unknown).
    fn context_window(&self, id: u64) -> u64 {
        let model = self.story_model(id).0;
        self.models.iter().find(|m| m.id == model).map_or(0, |m| m.context_window)
    }

    /// Tokens at which story `id` is summarised (see [`compact_limit`]).
    pub(super) fn summary_limit(&self, id: u64) -> u64 {
        compact_limit(self.context_window(id), self.memory_span, self.fixed_tokens(id))
    }

    /// Sends conversation `id`'s next request: a reply, or first a summary
    /// when the conversation outgrew its context budget.
    pub(super) fn request_reply(&mut self, id: u64, actions: &mut Vec<Action>) {
        let limit = self.summary_limit(id);
        let Some(conversation) = self.find(id) else {
            return;
        };
        let ask = if context_used(&conversation.entries) > limit { Ask::Summary } else { Ask::Reply };
        self.start_request(id, ask, 0, actions);
    }

    /// Has the model add what the latest turns taught the story to its
    /// memories, when [`REVIEW_EVERY`] prompts went by since the last time
    /// or `force`d (and there is a prompt to read). The request runs apart
    /// from the story: the user can carry on. A review that fails or takes
    /// longer than [`REVIEW_TIMEOUT`] leaves its turns for the next one.
    pub(super) fn review_memories(&mut self, id: u64, force: bool, actions: &mut Vec<Action>) {
        let request = self.next_id();
        let (model, reasoning) = self.side_model(id);
        let Some(conversation) = self.conversations.iter().find(|c| c.id == id) else {
            return;
        };
        if !conversation.roleplay() || conversation.load != Load::Loaded || conversation.reviewing.is_some() {
            return;
        }
        let from = first_unread(&conversation.entries, conversation.reviewed);
        let unread: Vec<StoredMessage> = conversation.entries[from..].iter().map(|e| e.message.clone()).collect();
        let prompts = unread.iter().filter(|m| m.is_prompt()).count();
        if prompts == 0 || (!force && prompts < REVIEW_EVERY) {
            return;
        }
        let world = conversation
            .world
            .as_deref()
            .and_then(|w| self.library.get(Kind::World, w))
            .map(|w| (w.name.as_str(), w.description.as_str()));
        let cast: Vec<&str> = conversation.cast.iter().map(|m| m.name.as_str()).collect();
        let player = conversation.player.as_ref().map_or("The user", |p| p.name.as_str());
        let partner = conversation.chat_partner().map(|m| m.name.as_str());
        let transcript = tools::transcript(&unread, player, partner, REVIEW_CHARS);
        let instructions = tools::reviewer_prompt(
            world,
            conversation.player.as_ref().map(|p| p.name.as_str()),
            &cast,
            &conversation.memories,
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let job = ReviewJob {
            conversation: id,
            request,
            model: model.clone(),
            reasoning,
            instructions,
            transcript,
            cancel: Arc::clone(&cancel),
        };
        if let Some(conversation) = self.find(id) {
            let before = conversation.reviewed;
            conversation.reviewed = before + prompts;
            conversation.reviewing = Some(Review {
                request,
                model,
                cancel,
                deadline: Instant::now() + REVIEW_TIMEOUT,
                before,
                memories: conversation.memories.clone(),
            });
            actions.push(Action::ReviewMemories(job));
        }
    }

    /// The review of `request` answered: it revises the story's memories
    /// (see [`tools::revise`]), and the request is billed with its next reply.
    /// A failed one leaves its turns for the next review. An answer for a
    /// story deleted, or given up on since, is dropped.
    pub fn memories_reviewed(
        &mut self,
        conversation: u64,
        request: u64,
        result: Result<(Option<ToolCall>, Usage), Error>,
        actions: &mut Vec<Action>,
    ) {
        let waiting =
            |c: &Conversation| c.id == conversation && c.reviewing.as_ref().is_some_and(|r| r.request == request);
        let Some(index) = self.conversations.iter().position(waiting) else {
            return;
        };
        let Some(review) = self.conversations[index].reviewing.take() else {
            return;
        };
        let Ok((call, usage)) = result else {
            self.conversations[index].reviewed = review.before;
            return;
        };
        let cost = cost_of(&self.models, &review.model, usage);
        let conversation = &mut self.conversations[index];
        conversation.carried_cost += cost;
        if let Some(call) = call.filter(|c| c.name == tools::REMEMBER) {
            let before = conversation.memories.clone();
            tools::revise(&call, &review.memories, &mut conversation.memories);
            // Kept with the last prompt it read, for a branch from before it.
            let read = conversation.reviewed;
            let last = conversation.entries.iter_mut().filter(|e| e.message.is_prompt()).take(read).last();
            if let Some(last) = last.filter(|_| before != conversation.memories) {
                last.message.review =
                    Some(openrp_core::Review::between(&before, &conversation.memories, review.before));
            }
        }
        if conversation.load == Load::Loaded {
            actions.push(Action::SaveSession(conversation.to_session()));
        }
    }

    /// Carries on the open chat's last reply, when its character's last
    /// words are the last thing in it: what the model writes next is added
    /// to that reply.
    pub(super) fn extend(&mut self, actions: &mut Vec<Action>) {
        let id = self.current;
        if self.find(id).is_some_and(|c| c.extendable()) {
            self.start_request(id, Ask::More, 0, actions);
        }
    }

    /// Adds the entry a request streams into (for more of a reply, takes
    /// the last one) and starts it. `attempt` counts the retries already
    /// spent on it.
    fn start_request(&mut self, id: u64, ask: Ask, attempt: usize, actions: &mut Vec<Action>) {
        let compaction = ask == Ask::Summary;
        let (entry_id, stream_id) = (self.next_id(), self.next_id());
        // A summary is side work, for the background model if it can hold
        // as much as the story's.
        let (model, reasoning) = if compaction { self.summary_model(id) } else { self.request_model(id) };
        let instructions = self.instructions(id);
        let mut state = self.state(id);
        if ask == Ask::More
            && let Some(name) = self.conversations.iter().find(|c| c.id == id).and_then(Conversation::chat_partner)
        {
            // The notes end in what to do now: go on, rather than reply.
            let (turn, more) = (CHAT_TURN.replace("{char}", &name.name), CHAT_CONTINUE.replace("{char}", &name.name));
            state = state.map(|s| format!("{}{more}", s.strip_suffix(&turn).unwrap_or(&s)));
        }
        let budget = keep_budget(self.summary_limit(id));
        let minds = self.look.minds();
        // The story's creativity, as a temperature the model takes; a summary keeps the model's own.
        let creativity = self.conversations.iter().find(|c| c.id == id).map(|c| c.direction.creativity);
        let takes = self.models.iter().find(|m| m.id == model).is_none_or(Model::takes_temperature);
        let takes_min_p = self.models.iter().any(|m| m.id == model && m.takes_min_p());
        let temperature = creativity.filter(|_| !compaction && takes).and_then(temperature);
        let Some(conversation) = self.find(id) else {
            return;
        };
        conversation.retry = None;
        conversation.updated = unix_now();
        // The prompt just written holds this cast, until the next summary.
        if conversation.prompt_cast.is_none() {
            conversation.prompt_cast = Some(conversation.cast.clone());
        }
        let mut history: Vec<StoredMessage> = conversation.entries.iter().map(|e| e.message.clone()).collect();
        let mut message = StoredMessage::new(Role::Assistant, String::new());
        let mut at = history.len();
        if compaction {
            message.compaction = true;
            // A prompt sent just now stays word for word after the summary,
            // and so do the latest turns before it.
            if history.last().is_some_and(StoredMessage::is_prompt) {
                at -= 1;
            }
            let cut = summary_cut(&history, at, budget);
            message.kept = at - cut;
            history.truncate(cut);
            let ask = if conversation.is_chat() {
                COMPACT_CHAT
            } else if conversation.world.is_some() {
                COMPACT_STORY
            } else {
                COMPACT_PROMPT
            };
            history.push(StoredMessage::new(Role::User, ask.to_owned()));
        }
        // More of a reply streams into it; anything else into a new entry.
        let (entry_id, extends) = if let Some(last) = conversation.entries.last().filter(|_| ask == Ask::More) {
            (last.id, Some(last.message.content.len()))
        } else {
            conversation.entries.insert(at, Entry::new(entry_id, message));
            (entry_id, None)
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let now = Instant::now();
        conversation.stream = Some(ActiveStream {
            id: stream_id,
            cancel: Arc::clone(&cancel),
            model: model.clone(),
            started: now,
            entry: entry_id,
            attempt,
            last_event: now,
            incomplete: None,
            wrote_text: false,
            extends,
        });
        actions.push(Action::SaveSession(conversation.to_session()));
        let job = SendJob {
            conversation: id,
            stream: stream_id,
            model,
            reasoning,
            instructions,
            history,
            state,
            tools: conversation.is_story(),
            minds,
            // A story is told only through its characters, so a reply must
            // call a tool, and a repair must describe who acted undescribed;
            // a summary calls none, though tools stay declared (providers
            // reject tool history without them). A chat has no tools: its
            // character answers in plain text.
            tool_choice: if !conversation.is_story() {
                None
            } else if compaction {
                Some(ToolChoice::None)
            } else if conversation.repairing {
                Some(ToolChoice::Function(tools::CREATE_CHARACTER))
            } else {
                Some(ToolChoice::Required)
            },
            temperature,
            takes_min_p,
            cancel,
        };
        if id == self.current {
            self.stick_to_bottom = true;
        }
        actions.push(Action::Send(job));
    }

    fn stream_target(conversations: &mut [Conversation], conversation: u64, stream: u64) -> Option<&mut Conversation> {
        conversations.iter_mut().find(|c| c.id == conversation && c.stream.as_ref().is_some_and(|s| s.id == stream))
    }

    /// Applies one streamed update.
    pub fn stream_event(&mut self, conversation: u64, stream: u64, event: StreamEvent) {
        if self.is_impersonation(conversation, stream) {
            self.impersonated(event);
            return;
        }
        let Some(conversation) = Self::stream_target(&mut self.conversations, conversation, stream) else {
            return;
        };
        let story = conversation.is_story();
        let Conversation { stream: Some(stream), entries, carried_cost, .. } = conversation else {
            return;
        };
        stream.last_event = Instant::now();
        let Some(entry) = entries.iter_mut().find(|e| e.id == stream.entry) else {
            return;
        };
        let message = &mut entry.message;
        let elapsed = u64::try_from(stream.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match event {
            StreamEvent::Ping => {}
            StreamEvent::ToolCallStarted { index, name } => {
                // Thinking ends where the first call starts.
                if message.content.is_empty() && message.reasoning_ms == 0 {
                    message.reasoning_ms = elapsed;
                }
                entry.streaming_calls.push(StreamingCall { index, name, arguments: String::new() });
            }
            StreamEvent::ToolCallDelta { index, delta } => {
                if let Some(call) = entry.streaming_calls.iter_mut().find(|c| c.index == index) {
                    call.arguments.push_str(&delta);
                }
            }
            // A story has no narrator: what its replies write outside their
            // calls is dropped. A summary is text, though.
            StreamEvent::Text(delta) if story && !message.compaction => stream.wrote_text |= !delta.trim().is_empty(),
            // More of a reply starts a paragraph of its own after a finished
            // sentence, and carries on the sentence otherwise.
            StreamEvent::Text(delta) if stream.extends == Some(message.content.len()) => {
                let delta = delta.trim_start();
                if !delta.is_empty() {
                    let ended = message.content.trim_end().ends_with(['.', '!', '?', '*', '"', '…']);
                    message.content.truncate(message.content.trim_end().len());
                    stream.extends = Some(message.content.len());
                    message.content.push_str(if ended { "\n\n" } else { " " });
                    message.content.push_str(delta);
                }
            }
            StreamEvent::Text(delta) => {
                // Models often open with blank lines; don't render them.
                let delta = if message.content.is_empty() { delta.trim_start() } else { &delta };
                // Thinking ends where the answer starts.
                if message.content.is_empty() && !delta.is_empty() {
                    message.reasoning_ms = elapsed;
                }
                message.content.push_str(delta);
            }
            StreamEvent::Reasoning(delta) => message.reasoning.push_str(&delta),
            StreamEvent::Completed(Completion { usage, tool_calls, incomplete }) => {
                // A reply of only tool calls thought until its first one;
                // one that never answered, until it completed.
                message.reasoning_ms =
                    match (message.reasoning.is_empty(), message.content.is_empty() && message.reasoning_ms == 0) {
                        (true, _) => 0,
                        (false, true) => elapsed,
                        (false, false) => message.reasoning_ms,
                    };
                // The finished calls replace their previews; they run when the stream ends.
                message.tool_calls =
                    tool_calls.into_iter().map(|call| ToolResult { call, output: String::new() }).collect();
                entry.streaming_calls.clear();
                // Failed attempts before this reply are billed with it; more
                // of a reply adds to what it cost.
                let cost = cost_of(&self.models, &stream.model, usage) + std::mem::take(carried_cost);
                let usage = if stream.extends.is_some() { message.usage + usage } else { usage };
                message.cost = if stream.extends.is_some() { message.cost + cost } else { cost };
                message.model = Some(stream.model.clone());
                message.usage = usage;
                stream.incomplete = incomplete;
            }
        }
    }

    /// Finishes a stream: saves the reply, retries, or shows why it failed.
    /// Returns `true` if the server rejected our API key.
    pub fn stream_end(
        &mut self,
        conversation: u64,
        stream: u64,
        result: Result<bool, Error>,
        actions: &mut Vec<Action>,
    ) -> bool {
        if self.is_impersonation(conversation, stream) {
            return self.impersonation_ended(&result);
        }
        let unauthorized = result.as_ref().is_err_and(Error::is_unauthorized);
        let id = conversation;
        let (note_id, minds) = (self.next_id(), self.look.minds());
        // A stream the user stopped is already detached and ends up here.
        let Some(target) = Self::stream_target(&mut self.conversations, id, stream) else {
            return false;
        };
        let Some(active) = target.stream.take() else {
            return false;
        };
        target.updated = unix_now();
        let Some(index) = target.entries.iter().position(|e| e.id == active.entry) else {
            return false;
        };
        // A chat's reply is its character's words alone: what small models
        // add around them (their name, the user's next line) goes.
        let names = target.chat_partner().map(|m| m.name.clone()).zip(target.player.as_ref().map(|p| p.name.clone()));
        let message = &mut target.entries[index].message;
        // More of a reply is cleaned only once it is kept: one that failed
        // or added nothing is cut off again, at a byte counted before any
        // cleaning.
        let grew = active.extends.is_none_or(|before| message.content.len() > before);
        let kept = active.extends.is_none() || (grew && matches!(result, Ok(true)));
        if let Some((partner, player)) = names.filter(|_| !message.compaction && result.is_ok() && kept) {
            message.content = tools::chat_text(&message.content, &partner, Some(&player));
        }
        let message = &target.entries[index].message;
        // `server_error` and a missing code are retried; `incomplete` is not.
        let failure = |code: &str, message: &str| {
            Err(Error::Response { code: Some(code.to_owned()), message: message.to_owned() })
        };
        let nothing = match active.extends {
            Some(_) => !grew,
            None => message.content.is_empty() && message.tool_calls.is_empty(),
        };
        let result = match (result, active.incomplete.as_deref()) {
            (Ok(true), incomplete) if nothing => match incomplete {
                // It wrote, but not through the characters: tried once more.
                None if active.wrote_text => failure(
                    NO_TOOL_CALL,
                    "The model answered in plain text instead of through the characters, so there is nothing to show. Some models \
                     don't follow the story's tools reliably: try again, or pick another model.",
                ),
                None => failure("server_error", "The model returned an empty response."),
                Some("max_output_tokens") => {
                    failure("incomplete", "The reply reached the model's output limit before it said anything.")
                }
                Some(reason) => failure("incomplete", &format!("The provider stopped the reply early ({reason}).")),
            },
            (Ok(false), _) => {
                Err(Error::Response { code: None, message: "The connection closed before the reply finished.".into() })
            }
            (other, _) => other,
        };
        match result {
            Err(error) => self.request_failed(id, &active, index, &error, actions),
            Ok(_) if target.entries[index].message.compaction => {
                self.compacted(id, index, active.incomplete.is_some(), actions);
            }
            Ok(_) => {
                let player = target.player.clone();
                let Conversation { entries, cast, scene, memories, auto_rounds, repairing, .. } = target;
                let was_repair = std::mem::take(repairing);
                let said = entries.iter().filter(|e| e.message.role == Role::User).map(|e| e.message.content.as_str());
                let people = cast.iter().flat_map(|m| [m.name.as_str(), m.description.as_str()]);
                let player_text = player.iter().flat_map(|p| [p.name.as_str(), p.description.as_str()]);
                let scripts = tools::Scripts::of(said.chain(people).chain(player_text));
                let calls = &mut entries[index].message.tool_calls;
                if let Some(reason) = &active.incomplete {
                    // Arguments cut off mid-way may be wrong: nothing runs.
                    for result in calls.iter_mut() {
                        "Not run: your reply was cut off before this call was complete.".clone_into(&mut result.output);
                    }
                    let note = if reason == "max_output_tokens" {
                        "The reply reached the model's output limit and was cut off.".to_owned()
                    } else {
                        format!("The provider stopped the reply early ({reason}).")
                    };
                    let mut message = StoredMessage::new(Role::Assistant, note);
                    message.failed = true;
                    entries.push(Entry::new(note_id, message));
                } else {
                    // Thoughts nobody asked for are not kept.
                    if !minds {
                        for result in calls.iter_mut() {
                            tools::forget_minds(&mut result.call);
                        }
                    }
                    let (cast_before, scene_before, known) = (cast.clone(), scene.clone(), memories.len());
                    // What is garbled never runs: small models sometimes drift into
                    // a script the story never uses.
                    let garbled: Vec<Option<String>> =
                        calls.iter_mut().map(|r| tools::drop_garbled(&mut r.call, &scripts)).collect();
                    // New characters first, so they can speak in the reply that made them.
                    for creating in [true, false] {
                        for result in calls.iter_mut().filter(|r| (r.call.name == tools::CREATE_CHARACTER) == creating)
                        {
                            result.output = tools::run(&mut result.call, cast, scene, memories, player.as_ref());
                        }
                    }
                    for (result, note) in calls.iter_mut().zip(garbled) {
                        if let Some(note) = note {
                            result.output = format!("{} {note}", result.output);
                        }
                    }
                    // Kept so deleting or regenerating the reply can undo it.
                    entries[index].message.change =
                        StoryChange::between(&cast_before, &scene_before, cast, scene, &memories[known..]);
                }
                let complete = active.incomplete.is_none() && *auto_rounds < AUTO_ROUNDS;
                // Everyone who acted this turn (since the user's message) must
                // be cast with a description: if not, the model describes them
                // next, made to call create_character.
                let turn = entries.iter().rposition(|e| e.message.role == Role::User).map_or(0, |i| i + 1);
                let calls = entries[turn..].iter().flat_map(|e| e.message.tool_calls.iter().map(|r| &r.call));
                // One repair a reply: a model that could not describe them
                // once would only spend more requests showing nothing.
                let repair = complete && !was_repair && !tools::undescribed(calls, cast, player.as_ref()).is_empty();
                // A reply that only called tools (say, created a character)
                // showed nothing yet: the model carries on. A repair showed
                // its turn already.
                let message = &entries[index].message;
                let silent = message.content.trim().is_empty()
                    && !message.tool_calls.iter().any(|r| tools::shows_speech(&r.call));
                let carry_on = complete && !repair && !was_repair && !message.tool_calls.is_empty() && silent;
                if repair || carry_on {
                    *auto_rounds += 1;
                }
                *repairing = repair;
                actions.push(Action::SaveSession(target.to_session()));
                if repair || carry_on {
                    self.request_reply(id, actions);
                } else if active.incomplete.is_none() {
                    self.review_memories(id, false, actions);
                }
            }
        }
        // It finished or failed, and waits for the user.
        if self.find(id).is_some_and(|c| !c.busy()) {
            actions.push(Action::Attention);
        }
        unauthorized
    }

    /// A request failed with `error`: compact and resend, retry later, or
    /// give up and show the error.
    fn request_failed(
        &mut self,
        id: u64,
        active: &ActiveStream,
        index: usize,
        error: &Error,
        actions: &mut Vec<Action>,
    ) {
        let note_id = self.next_id();
        let Some(conversation) = self.find(id) else {
            return;
        };
        let compaction = conversation.entries[index].message.compaction;
        let ask = match (compaction, active.extends) {
            (true, _) => Ask::Summary,
            (false, Some(_)) => Ask::More,
            (false, None) => Ask::Reply,
        };
        let can_compact = ask == Ask::Reply && context_used(&conversation.entries) > 0;
        // Compacting or retrying redoes the request; what streamed is
        // dropped (more of a reply goes back to where it was).
        let drop = |conversation: &mut Conversation| match active.extends {
            Some(before) => {
                let entry = &mut conversation.entries[index];
                entry.message.content.truncate(before);
                entry.display_key = (usize::MAX, 0, false);
            }
            None => _ = conversation.entries.remove(index),
        };
        if error.is_context_overflow() && can_compact {
            drop(conversation);
            self.start_request(id, Ask::Summary, 0, actions);
            return;
        }
        // A reply that skipped the tools gets one more chance.
        let skipped_tools = error.code() == Some(NO_TOOL_CALL) && active.attempt == 0;
        if (error.is_retryable() || skipped_tools) && active.attempt < MAX_RETRIES {
            drop(conversation);
            // As long as the server asks, if it says.
            let wait = error.retry_after().unwrap_or(RETRY_DELAYS[active.attempt]);
            conversation.retry =
                Some(Retry { at: Instant::now() + wait, attempt: active.attempt + 1, ask, error: error.to_string() });
            return;
        }
        let text = if error.is_context_overflow() {
            "This conversation no longer fits the model's context window, even summarised. Start a new chat, or pick a model with a larger window."
                .to_owned()
        } else if compaction {
            format!("Summarising the conversation failed: {error}")
        } else {
            error.to_string()
        };
        let cost = std::mem::take(&mut conversation.carried_cost);
        // More of a reply that failed leaves the reply as it was.
        if active.extends.is_some() {
            drop(conversation);
        }
        let entry = &mut conversation.entries[index];
        entry.keep_streamed_speech();
        if entry.message.content.is_empty() && entry.message.tool_calls.is_empty() {
            entry.message.content = text;
            entry.message.failed = true;
            entry.message.cost += cost;
            entry.doc = None;
        } else {
            let mut message = StoredMessage::new(Role::Assistant, text);
            message.failed = true;
            message.cost = cost;
            conversation.entries.insert(index + 1, Entry::new(note_id, message));
        }
        actions.push(Action::SaveSession(conversation.to_session()));
    }

    /// A summary finished streaming: send the reply it was made for. A
    /// summary that was cut off is not trusted.
    fn compacted(&mut self, id: u64, index: usize, cut_off: bool, actions: &mut Vec<Action>) {
        let Some(conversation) = self.find(id) else {
            return;
        };
        if cut_off {
            let entry = &mut conversation.entries[index];
            "Summarising the conversation failed: the summary reached the output limit."
                .clone_into(&mut entry.message.content);
            entry.message.failed = true;
            entry.doc = None;
            actions.push(Action::SaveSession(conversation.to_session()));
            return;
        }
        actions.push(Action::SaveSession(conversation.to_session()));
        // The history starts over from the summary, and so does any cache:
        // the prompt is written with the cast as it is now.
        conversation.prompt_cast = None;
        self.start_request(id, Ask::Reply, 0, actions);
    }

    /// Continues a reply that failed or was interrupted.
    pub(super) fn resume(&mut self, id: u64, actions: &mut Vec<Action>) {
        if self.find(id).is_some_and(|c| c.resumable()) {
            self.request_reply(id, actions);
        }
    }

    /// Stops the current conversation's stream and retry, keeping partial
    /// output, and the AI writing the user's message.
    pub(super) fn stop(&mut self, actions: &mut Vec<Action>) {
        if self.impersonating() {
            self.stop_impersonating();
        }
        let conversation = self.current();
        let mut stopped = conversation.retry.take().is_some();
        if let Some(stream) = conversation.stream.take() {
            stream.cancel.store(true, Ordering::Relaxed);
            if let Some(entry) = conversation.entries.iter_mut().find(|e| e.id == stream.entry) {
                entry.keep_streamed_speech();
            }
            conversation
                .entries
                .retain(|e| e.id != stream.entry || !e.message.content.is_empty() || !e.message.tool_calls.is_empty());
            stopped = true;
        }
        if stopped {
            actions.push(Action::SaveSession(conversation.to_session()));
        }
    }

    /// Sends due retries and gives up on streams that went silent and on
    /// memory reviews that take too long.
    pub fn tick(&mut self, now: Instant, actions: &mut Vec<Action>) {
        let mut due = Vec::new();
        let mut silent = Vec::new();
        for c in &mut self.conversations {
            if c.reviewing.as_ref().is_some_and(|r| r.deadline <= now)
                && let Some(review) = c.reviewing.take()
            {
                review.cancel.store(true, Ordering::Relaxed);
                c.reviewed = review.before;
            }
        }
        self.notices.retain(|n| n.until > now);
        for c in &self.conversations {
            if let Some(retry) = c.retry.as_ref().filter(|r| r.at <= now) {
                due.push((c.id, retry.ask, retry.attempt));
            }
            if let Some(stream) =
                c.stream.as_ref().filter(|s| now.saturating_duration_since(s.last_event) > IDLE_TIMEOUT)
            {
                stream.cancel.store(true, Ordering::Relaxed);
                silent.push((c.id, stream.id));
            }
        }
        for (id, ask, attempt) in due {
            self.start_request(id, ask, attempt, actions);
        }
        for (id, stream) in silent {
            let quiet = Error::Response { code: None, message: "The connection went quiet.".into() };
            self.stream_end(id, stream, Err(quiet), actions);
        }
    }

    /// When [`Chat::tick`] next has something to do.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let deadline = |c: &Conversation| {
            c.retry.as_ref().map(|r| r.at).or_else(|| c.stream.as_ref().map(|s| s.last_event + IDLE_TIMEOUT))
        };
        let reviews = self.conversations.iter().filter_map(|c| c.reviewing.as_ref().map(|r| r.deadline));
        let notices = self.notices.iter().map(|n| n.until);
        self.conversations.iter().filter_map(deadline).chain(reviews).chain(notices).min()
    }

    /// Whether anything streams, which animates the screen.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.impersonation.is_some() || self.conversations.iter().any(|c| c.stream.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn story_prompts() {
        let member = |name: &str, description: &str, present: bool| CastMember {
            id: name.to_lowercase(),
            name: name.into(),
            description: description.into(),
            present,
            ..CastMember::default()
        };
        assert_eq!(story_prompt(None, None, &[], true), PLAIN_CHAT);
        let alone = story_prompt(Some(("Panem", "Twelve districts.", &[])), None, &[], true);
        assert!(
            alone.starts_with(&ROLEPLAY.replace("{minds}", NOTE_MINDS))
                && alone.ends_with("# World: Panem\n\nTwelve districts.")
        );
        let gale = Player {
            name: "Gale".into(),
            aliases: vec!["Hunter".into()],
            description: "A hunter.".into(),
            ..Player::default()
        };
        let cast = [member("Katniss", "A hunter.", true), member("Rue", " ", true), member("Peeta", "A baker.", false)];
        let full = story_prompt(Some(("Panem", "", &[])), Some(&gale), &cast, true);
        assert!(full.contains(
            "# The user's character: Gale\n\n(Formerly called Hunter; they are the same person.)\n\nA hunter.\n\nGale is played by the user alone"
        ));
        assert!(full.contains(&format!(
            "# Cast\n\n{CAST}\n\n## Katniss\n\nA hunter.\n\n## Rue\n\n{UNDESCRIBED}\n\n## Peeta\n\nA baker."
        )));
        // Who is here, the scene and memories change every turn: never in the prompt.
        let moved =
            [member("Katniss", "A hunter.", false), member("Rue", " ", true), member("Peeta", "A baker.", true)];
        assert_eq!(
            story_prompt(Some(("Panem", "", &[])), Some(&gale), &moved, true),
            full,
            "the prompt stays cacheable"
        );
    }

    #[test]
    fn cards_examples_and_lore_reach_the_model() {
        let entry = |keys: &[&str], content: &str, constant| LoreEntry {
            keys: keys.iter().map(|k| (*k).to_owned()).collect(),
            content: content.into(),
            constant,
        };
        let world_lore =
            [entry(&[], "Magic is rare.", true), entry(&["Lantern"], "The Lantern is {{user}}'s inn.", false)];
        let mira = CastMember {
            name: "Mira".into(),
            description: "{{char}} runs a bar; she likes {{user}}.".into(),
            examples: "<START>\n{{user}}: Hi.\n{{char}}: *nods*\n<START>\n{{char}}: Again?".into(),
            lore: vec![entry(&["ale"], "{{char}} brews her own ale.", false)],
            present: true,
            ..CastMember::default()
        };
        let gale = Player { name: "Gale".into(), ..Player::default() };
        let prompt = story_prompt(Some(("Ard", "", &world_lore)), Some(&gale), std::slice::from_ref(&mira), true);
        assert!(prompt.contains("## Mira\n\nMira runs a bar; she likes Gale."), "{prompt}");
        assert!(prompt.contains(&format!("### How Mira talks\n\n{EXAMPLES}\n\nGale: Hi.\nMira: *nods*\nMira: Again?")));
        assert!(
            prompt.ends_with(&format!("# Lore\n\n{LORE_ALWAYS}\n\nMagic is rare.")),
            "only constant lore in the prompt"
        );
        assert_eq!(examples("a\n\n<START>\n\n\n\nb\n<start>\n"), "a\n\nb", "one blank line between blocks");

        let found =
            lore_in_play(&world_lore, std::slice::from_ref(&mira), "Gale: Two ALES at the lantern, please.", "Gale");
        assert_eq!(found, ["The Lantern is Gale's inn.", "Mira brews her own ale."]);
        assert!(lore_in_play(&world_lore, &[], "Nothing here.", "Gale").is_empty());
        let state = story_state(
            (None, &[]),
            (&[], &CastSince::default(), true),
            &Past { lore: found, ..Past::default() },
            "",
            (Direction::default(), ""),
        );
        assert!(state.contains(&format!("# Lore\n\n{LORE}\n\nThe Lantern is Gale's inn.")));

        // A story opened by a greeting starts with the user, for providers that need it.
        let greeting = super::tools::greeting("Mira", "Hello.");
        let items = input_items(&[greeting, StoredMessage::new(Role::User, "Hi.".into())]);
        assert!(matches!(&items[0], InputItem::Message { role: Role::User, text } if text == STORY_BEGINS));
        assert!(matches!(&items[1], InputItem::ToolCall(_)));
    }

    #[test]
    fn a_replys_calls_go_together_then_their_results() {
        let made = |id: &str, name: &str, extra: &str| ToolResult {
            call: ToolCall { call_id: id.into(), name: name.into(), arguments: "{}".into(), extra: extra.into() },
            output: format!("{id} done"),
        };
        let mut reply = StoredMessage::new(Role::Assistant, String::new());
        reply.tool_calls = vec![made("a", "speak", "{}"), made("b", "remember", "")];
        let items = input_items(&[StoredMessage::new(Role::User, "Hi.".into()), reply]);
        let ids: Vec<&str> = items
            .iter()
            .filter_map(|item| match item {
                InputItem::ToolCall(call) => Some(call.call_id.as_str()),
                InputItem::ToolOutput { call_id, .. } => Some(call_id.as_str()),
                InputItem::Message { .. } => None,
            })
            .collect();
        assert_eq!(ids, ["a", "b", "a", "b"], "Gemini refuses a step split by its results");
        assert_eq!(request_shape(&items), "user, call speak (signed), call remember, result, result");
        let long = vec![InputItem::text(Role::User, "x"); SHAPE_ITEMS + 3];
        assert!(request_shape(&long).starts_with("3 earlier, user"));
    }

    #[test]
    fn the_story_state_rides_on_the_latest_message() {
        let member = |name: &str, present: bool| CastMember { name: name.into(), present, ..CastMember::default() };
        let nobody = story_state(
            (None, &[]),
            (&[member("Peeta", false)], &CastSince::default(), true),
            &Past::default(),
            "",
            (Direction::default(), ""),
        );
        assert!(
            nobody.starts_with(STATE) && nobody.contains(NOBODY_HERE) && nobody.contains(&format!("{ELSEWHERE} Peeta"))
        );
        assert!(nobody.contains("Not set yet"), "the model is asked to set the scene");
        let memories = vec!["Peeta saved Katniss.".to_owned(), "Rue is hurt.".to_owned()];
        let full = story_state(
            (Some("Gale"), &[]),
            (&[member("Katniss", true), member("Rue", true)], &CastSince::default(), true),
            &Past { memories, ..Past::default() },
            " The woods. ",
            (Direction::default(), " Keep it short. "),
        );
        let expected = format!(
            "# The scene\n\nThe woods.\n\n# In the scene\n\nKatniss, Rue\n\n# Memories\n\n{MEMORIES}\n\n- Peeta saved Katniss.\n- Rue is hurt.\n\n# Direction\n\n{DIRECTION}\n\nKeep it short."
        );
        let turn = STORY_TURN.replace("{user}", "Gale");
        assert!(full.ends_with(&format!("{expected}\n\n{turn}")), "the direction, then what to do now, last: {full}");
        assert!(
            turn.contains("Never write what Gale says")
                && nobody.ends_with("stop where the user's character can respond.")
        );
        // Names the user brought in who are not cast come just before what to do now.
        let named = story_state(
            (Some("Gale"), &["Cato".to_owned()]),
            (&[], &CastSince::default(), true),
            &Past::default(),
            "",
            (Direction::default(), ""),
        );
        let (new, last) = (named.find("# Someone new").expect("a section"), named.rfind(&turn).expect("the turn"));
        assert!(new < last && named.contains("names Cato, not in the cast"), "{named}");
        // Creativity and length come before the note; at their defaults they say nothing.
        let wild = Direction { creativity: Creativity::Wild, length: Length::Short, pace: Pace::Slow };
        let directed =
            story_state((None, &[]), (&[], &CastSince::default(), true), &Past::default(), "", (wild, "Slow burn."));
        let direction = directed.split("# Direction").nth(1).expect("a direction section");
        let (bold, short, note) =
            (direction.find("Go wild"), direction.find("Keep replies short"), direction.find("Slow burn."));
        assert!(bold < direction.find("Take it slowly") && direction.find("Take it slowly") < short);
        assert!(bold < short && short < note && bold.is_some(), "{direction}");
        assert!(
            !story_state(
                (None, &[]),
                (&[], &CastSince::default(), true),
                &Past::default(),
                "",
                (Direction::default(), " ")
            )
            .contains("# Direction")
        );
        assert_eq!((temperature(Creativity::Balanced), temperature(Creativity::Grounded)), (None, Some(0.6)));

        // After the prompt, or after the result of the last call.
        let mut items = vec![InputItem::text(Role::User, "Hi.")];
        attach_state(&mut items, "STATE");
        assert!(matches!(&items[..], [InputItem::Message { text, .. }] if text == "Hi.\n\nSTATE"));
        items.push(InputItem::ToolOutput { call_id: "c".into(), output: "Done.".into() });
        attach_state(&mut items, "STATE");
        assert!(matches!(&items[1], InputItem::ToolOutput { output, .. } if output == "Done.\n\nSTATE"));
        let mut items = vec![InputItem::text(Role::Assistant, "Hello.")];
        attach_state(&mut items, "STATE");
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn what_the_story_brings_back_reaches_the_model() {
        let mind =
            CastMember { name: "Mara".into(), mind: "Wants the key.".into(), present: true, ..CastMember::default() };
        let away = CastMember { name: "Rue".into(), mind: "Asleep.".into(), ..CastMember::default() };
        let past = Past {
            recalled: vec!["Mara: Never lend it.".into(), "Gale: I swear.".into()],
            worn: vec!["a slow smile spreads".into()],
            ..Past::default()
        };
        let state = story_state(
            (None, &[]),
            (&[mind.clone(), away], &CastSince::default(), true),
            &past,
            "",
            (Direction::default(), ""),
        );
        // Their inner life off: neither asked for nor sent.
        let off =
            story_state((None, &[]), (&[mind], &CastSince::default(), false), &past, "", (Direction::default(), ""));
        let world = Some(("Ard", "", &[][..]));
        assert!(!off.contains("Wants the key.") && off.contains("Mara: Never lend it."), "{off}");
        assert!(story_prompt(world, None, &[], true).contains("speak's minds"));
        let bare = story_prompt(world, None, &[], false);
        assert!(!bare.contains("minds") && bare.contains("goes in gone.\n- When something happens"), "{bare}");
        assert!(state.contains(&format!("# On their minds\n\n{MINDS}\n\n- Mara: Wants the key.\n\n")), "{state}");
        assert!(!state.contains("Asleep."), "only of those in the scene");
        assert!(state.contains("# Recalled") && state.contains("Mara: Never lend it.\n\n---\n\nGale: I swear."));
        assert!(state.contains("“a slow smile spreads”."));
        assert!(chat_state("Mara", &past, (Direction::default(), "")).contains("# Worn out"));

        // What a summary replaced, turn by turn; what it kept is still read.
        let said = |role, text: &str| StoredMessage::new(role, text.into());
        let mut summary = said(Role::Assistant, "They met.");
        (summary.compaction, summary.kept) = (true, 2);
        let messages = [
            said(Role::User, "Hello. (be brief)"),
            said(Role::Assistant, "Mara: The key is brass."),
            said(Role::User, "And now?"),
            said(Role::Assistant, "Now we wait."),
            summary,
            said(Role::User, "Fine."),
        ];
        let entries: Vec<Entry> = messages.into_iter().zip(1..).map(|(m, id)| Entry::new(id, m)).collect();
        assert_eq!(summarised(&entries, "Gale", Some("Mara")), ["Gale: Hello.\n\nMara: The key is brass."]);
        assert!(summarised(&entries[..4], "Gale", Some("Mara")).is_empty(), "nothing was replaced yet");
        assert_eq!(latest_replies(&entries, Some("Mara")), ["Now we wait.", "The key is brass."]);
    }

    #[test]
    fn the_prompt_keeps_its_cast_until_a_summary() {
        let member = |id: &str, description: &str| CastMember {
            id: id.into(),
            name: id.into(),
            description: description.into(),
            present: true,
            ..CastMember::default()
        };
        let held = vec![member("Katniss", "A hunter."), member("Boggs", "A soldier.")];
        // Nothing held yet: the prompt is written with the cast as it is.
        let none = cast_since(None, &held);
        assert!(none.changed.is_empty() && none.gone.is_empty());
        assert!(cast_since(Some(&held), &held).changed.is_empty(), "nothing changed");

        // Since: Rue joined, Katniss was described anew, Boggs died; moving
        // in and out of the scene is the state's anyway.
        let mut katniss = member("Katniss", "The Mockingjay.");
        katniss.present = false;
        let cast = vec![katniss, member("Rue", "A girl.")];
        let since = cast_since(Some(&held), &cast);
        let names: Vec<&str> = since.changed.iter().map(|m| m.name.as_str()).collect();
        assert_eq!((names, since.gone.clone()), (vec!["Katniss", "Rue"], vec!["Boggs"]));
        let mut away = held.clone();
        away[1].present = false;
        assert!(cast_since(Some(&held), &away).changed.is_empty(), "leaving the scene is no change");

        // The prompt, written with what it holds, stays as it was.
        let world = Some(("Panem", "Districts.", &[][..]));
        assert_eq!(story_prompt(world, None, &held, true), story_prompt(world, None, &held, true));
        assert!(!story_prompt(world, None, &held, true).contains("Rue"));
        // The state says what changed, after who is where.
        let state =
            story_state((Some("Gale"), &[]), (&cast, &since, true), &Past::default(), "", (Direction::default(), ""));
        let (gone, joined) = (state.find("# Gone").unwrap(), state.find("# Cast since").unwrap());
        assert!(state.find("# In the scene").unwrap() < gone && gone < joined, "{state}");
        assert!(state.contains(&format!("{GONE} Boggs")));
        assert!(state.contains("## Katniss\n\nThe Mockingjay.") && state.contains("## Rue\n\nA girl."), "{state}");
    }

    #[test]
    fn summaries_keep_the_latest_turns() {
        let prompt = |text: &str| StoredMessage::new(Role::User, text.into());
        let reply = |text: &str| StoredMessage::new(Role::Assistant, text.into());
        let history = [
            prompt("a"),
            reply("A"),
            prompt("b"),
            reply("B"),
            prompt("c"),
            reply("C"),
            prompt("d"),
            reply("D"),
            prompt("new"),
        ];
        // Before a new prompt: up to three earlier turns stay, while they fit.
        assert_eq!(summary_cut(&history, 8, 10_000), 2);
        assert_eq!(summary_cut(&history, 8, 4), 4, "only what fits the budget");
        assert_eq!(summary_cut(&history, 8, 0), 8, "nothing fits: everything is summarised");
        // Mid-turn (no new prompt): the turn under way stays whole.
        let under_way = &history[..8];
        assert_eq!(summary_cut(under_way, 8, 0), 6);
        // A single turn: something must be summarised.
        assert_eq!(summary_cut(&history[..2], 2, 10_000), 2);
        // Never back past the previous summary.
        let mut summary = reply("S");
        summary.compaction = true;
        let after = [prompt("a"), reply("A"), summary, prompt("b"), reply("B"), prompt("new")];
        assert_eq!(summary_cut(&after, 5, 10_000), 3);

        // The model reads the summary, the turns it kept, then the rest.
        let mut summary = reply("Earlier: a and b.");
        (summary.compaction, summary.kept) = (true, 2);
        let history = [prompt("a"), reply("A"), prompt("b"), reply("B"), summary, prompt("new")];
        let items = input_items(&history);
        let texts: Vec<&str> = items
            .iter()
            .filter_map(|i| if let InputItem::Message { text, .. } = i { Some(text.as_str()) } else { None })
            .collect();
        assert_eq!(texts.len(), 4);
        assert!(texts[0].ends_with("Earlier: a and b.") && texts[1..] == ["b", "B", "new"]);
    }

    #[test]
    fn reviews_start_after_the_prompts_read() {
        let entry = |role, id| Entry::new(id, StoredMessage::new(role, "x".into()));
        let entries =
            [entry(Role::User, 1), entry(Role::Assistant, 2), entry(Role::User, 3), entry(Role::Assistant, 4)];
        assert_eq!(first_unread(&entries, 0), 0);
        assert_eq!(first_unread(&entries, 1), 2);
        assert_eq!(first_unread(&entries, 2), 4);
        assert_eq!(first_unread(&entries, 9), 4);
    }

    #[test]
    fn out_of_character_instructions_are_marked() {
        assert_eq!(user_text("I knock."), "I knock.");
        assert_eq!(user_text("I knock.\n/ooc make it tense"), format!("I knock.\n\n{OOC}\n\nmake it tense"));
        assert_eq!(user_text("  /ooc  skip ahead a day "), format!("{OOC}\n\nskip ahead a day"));
        assert_eq!(user_text("/oocx"), "/oocx", "only the command itself");
        assert_eq!(
            user_text("I knock. (make it tense) I wait."),
            format!("I knock. (OOC: make it tense) I wait.\n\n{OOC_ASIDES}")
        );
        assert_eq!(user_text("I knock. (tense)\n/ooc slow"), format!("I knock. (OOC: tense)\n\n{OOC}\n\nslow"));
        assert_eq!(user_text("f(x) :("), "f(x) :(", "as typed");
        let items = input_items(&[StoredMessage::new(Role::User, "Hi.\n/ooc be brief".into())]);
        assert!(
            matches!(&items[0], InputItem::Message { text, .. } if text.ends_with("be brief") && text.contains(OOC))
        );
        assert_eq!(tools::user_display("I *wave*.\n/ooc a *dark* turn"), "I *wave*. \u{E000}a dark turn\u{E001}");
        assert_eq!(tools::user_display("/ooc skip *ahead*"), "\u{E000}skip ahead\u{E001}", "no marks");
        assert_eq!(tools::split_ooc("/ooc"), ("", None));
    }

    #[test]
    fn compaction_budget() {
        // Three quarters of a small window; never more than the cap.
        assert_eq!(compact_limit(32_000, None, 0), 24_000);
        assert_eq!(compact_limit(0, None, 0), MAX_CONTEXT, "an unknown window is taken as 128k");
        assert_eq!(compact_limit(200_000, None, 0), MAX_CONTEXT);
        assert_eq!(compact_limit(1_000_000, None, 0), MAX_CONTEXT);
        // The user's pick, inside the window and never tiny.
        assert_eq!(compact_limit(1_000_000, Some(u64::MAX), 0), 750_000);
        assert_eq!(compact_limit(200_000, Some(16_000), 0), 16_000);
        assert_eq!(compact_limit(200_000, Some(1), 0), MIN_SPAN);
        // Raised over a prompt that would fill it by itself.
        assert_eq!(compact_limit(200_000, Some(16_000), 14_000), 21_000 + MIN_SPAN);
        assert_eq!(compact_limit(32_000, Some(16_000), 60_000), 24_000);
    }

    #[test]
    fn history_starts_at_the_latest_summary() {
        let mut summary = StoredMessage::new(Role::Assistant, "did A".into());
        summary.compaction = true;
        let mut failed = summary.clone();
        failed.failed = true;
        let history = [
            StoredMessage::new(Role::User, "old".into()),
            summary,
            StoredMessage::new(Role::User, "next".into()),
            failed,
        ];
        let items = input_items(&history);
        assert_eq!(items.len(), 2, "old messages and the failed summary are left out");
        assert!(matches!(&items[0], InputItem::Message { role: Role::User, text } if text.ends_with("did A")));
    }
}
