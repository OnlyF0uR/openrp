//! Acting on a whole response, the turn a prompt started: the user's
//! message and everything up to the next one (replies, rounds that went on
//! by themselves, notes about failures, summaries).
//!
//! * Edit makes the turn's replies editable at once, a field per character
//!   bubble. Edited speech is rewritten in the reply's speak call, so it
//!   stays bubbles and the model sees the call as edited. A reply without
//!   characters (a plain chat's) keeps its edited text only.
//! * Regenerate (last turn only) sends its prompt again, as if just sent.
//!   The replies it had are kept as a swipe: the last turn's ‹ › switch
//!   between every reply its prompt got.
//! * Branch copies the story up to here, to take it another way.
//! * Delete removes the prompt and everything that answered it.
//!
//! Regenerating, swiping, or deleting the last turn rewinds the story too:
//! each reply recorded what its tools changed (cast, scene, memories), and
//! that is undone in reverse, except what was changed again since; swiping
//! to a reply makes its changes again. Deleting an earlier turn only
//! removes messages, as later turns build on what it did. What removed
//! replies cost is not forgotten: swiped-away replies keep theirs, a reply
//! that failed is billed with the one replacing it, and a deleted turn's
//! cost moves to the reply before it.

use std::ops::Range;

use openrp_core::{Role, StoredMessage};

use super::stream::is_summary;
use super::tools::{self, Part};
use super::{Chat, Conversation, Entry, Load};
use crate::app::Action;
use crate::form::Fields;

/// Replies being edited, in one conversation.
pub(super) struct TurnEdit {
    /// The conversation they belong to.
    pub conversation: u64,
    /// What each field edits, in order.
    pub slots: Vec<Slot>,
    /// One field per slot.
    pub fields: Fields,
}

/// What one field of a turn edit holds.
pub(super) struct Slot {
    /// Id of the reply.
    pub entry: u64,
    /// The character whose bubble it is, or `None` for a whole reply
    /// without characters.
    pub character: Option<String>,
    /// The text before editing.
    pub text: String,
}

/// The turn holding entry `index`: from the user message that started it
/// up to the next one.
pub(super) fn turn(entries: &[Entry], index: usize) -> Range<usize> {
    if entries.is_empty() {
        return 0..0;
    }
    let index = index.min(entries.len() - 1);
    let start = entries[..=index].iter().rposition(|e| e.message.role == Role::User).unwrap_or(0);
    let end = entries
        .iter()
        .skip(start + 1)
        .position(|e| e.message.role == Role::User)
        .map_or(entries.len(), |i| start + 1 + i);
    start..end
}

/// Where a turn's actions are drawn: under its last entry that is not a
/// summary (its prompt, when nothing answered it).
pub(super) fn anchor(entries: &[Entry], turn: &Range<usize>) -> usize {
    turn.clone().rev().find(|&i| !entries[i].message.compaction).unwrap_or(turn.start)
}

/// Whether `message` is a reply the user saw, so one to edit or to swipe
/// back to: model output, shown, not a summary.
fn shown_reply(message: &StoredMessage) -> bool {
    message.is_reply() && (!message.content.is_empty() || !message.tool_calls.is_empty())
}

/// Whether the turn has replies to edit.
pub(super) fn has_editable(entries: &[Entry], turn: &Range<usize>) -> bool {
    entries[turn.clone()].iter().any(|e| shown_reply(&e.message))
}

impl Conversation {
    /// Whether turns can be changed now: loaded and nothing on its way.
    fn settled(&self) -> bool {
        self.load == Load::Loaded && !self.busy()
    }

    /// Undoes, in reverse, what the replies in `range` changed in the story.
    fn rewind(&mut self, range: Range<usize>) {
        let Self { entries, cast, scene, memories, .. } = self;
        for entry in entries[range].iter().rev() {
            if let Some(change) = &entry.message.change {
                change.undo(cast, scene, memories);
            }
        }
    }

    /// Undoes, in reverse, what the memory reviews that read up to a prompt
    /// in `range` did, so what is left is reviewed again. Only a branch
    /// does: a regenerated turn keeps what the turns before it taught.
    fn unlearn(&mut self, range: Range<usize>) {
        let Self { entries, memories, reviewed, .. } = self;
        for review in entries[range].iter().rev().filter_map(|e| e.message.review.as_ref()) {
            review.undo(memories);
            *reviewed = review.before.min(*reviewed);
        }
    }

    /// Entries in `range` are about to go: a summary after them that keeps
    /// some of them word for word keeps fewer, and a prompt among them the
    /// memory reviews read counts no more. Nor is the model told any more of
    /// someone only they brought in.
    fn forget(&mut self, range: &Range<usize>) {
        self.recast();
        let prompts_before = self.entries[..range.start].iter().filter(|e| e.message.is_prompt()).count();
        let removed = self.entries[range.clone()].iter().filter(|e| e.message.is_prompt()).count();
        let read = self.reviewed.saturating_sub(prompts_before).min(removed);
        self.reviewed -= read;
        if let Some(at) = self.entries.iter().rposition(|e| is_summary(&e.message)).filter(|&at| at >= range.end) {
            let kept = &mut self.entries[at].message.kept;
            let window = at - (*kept).min(at)..at;
            *kept -= range.end.min(window.end).saturating_sub(range.start.max(window.start));
        }
    }

    /// The last prompt's index and how its replies can be swiped: the one
    /// shown (from 0) and how many there are. `None` without a prompt.
    pub(super) fn swipes(&self) -> Option<(usize, usize, usize)> {
        let prompt = self.entries.iter().rposition(|e| e.message.role == Role::User)?;
        let message = &self.entries[prompt].message;
        Some((prompt, message.swipe.min(message.swipes.len()), message.swipes.len() + 1))
    }

    /// The greeting opening the story and the others it can be swiped to:
    /// (the one shown, from 0, and how many), while nobody wrote yet.
    pub(super) fn greetings(&self) -> Option<(usize, usize)> {
        if self.entries.iter().any(|e| e.message.role == Role::User) {
            return None;
        }
        let first = &self.entries.first()?.message;
        let whole =
            first.role == Role::Assistant && !first.swipes.is_empty() && first.swipes.iter().all(|s| s.len() == 1);
        whole.then(|| (first.swipe.min(first.swipes.len()), first.swipes.len() + 1))
    }
}

impl Chat {
    /// Makes the replies of the turn holding entry `index` editable.
    pub(super) fn edit_turn(&mut self, index: usize) {
        let current = self.current;
        let conversation = self.current();
        if !conversation.settled() || index >= conversation.entries.len() {
            return;
        }
        let story = conversation.roleplay();
        let partner = conversation.chat_partner().map(|m| m.name.clone());
        let turn = turn(&conversation.entries, index);
        let mut slots = Vec::new();
        for entry in conversation.entries[turn].iter_mut().filter(|e| shown_reply(&e.message)) {
            entry.refresh_display(false, (story, partner.as_deref(), &|_| false));
            if entry.parts.is_empty() {
                if !entry.display.is_empty() {
                    slots.push(Slot { entry: entry.id, character: None, text: entry.display.clone() });
                }
                continue;
            }
            // A field per character; notes stay as they are.
            for part in &entry.parts {
                if let Part::Said { character, text } = part {
                    slots.push(Slot { entry: entry.id, character: Some(character.clone()), text: text.clone() });
                }
            }
        }
        if !slots.is_empty() {
            self.selection = None;
            let texts: Vec<String> = slots.iter().map(|s| s.text.clone()).collect();
            self.turn_edit = Some(TurnEdit { conversation: current, slots, fields: Fields::multiline(&texts) });
        }
    }

    /// The open conversation's turn edit, if one is open.
    pub(super) fn turn_edit(&mut self) -> Option<&mut TurnEdit> {
        let current = self.current;
        self.turn_edit.as_mut().filter(|e| e.conversation == current)
    }

    /// Applies the edit to each changed reply: a character's speech is
    /// rewritten in its speak call (so it stays a bubble, and the model
    /// sees the call as edited), an emptied character leaves the reply, and
    /// a reply emptied entirely is removed. A reply without characters
    /// keeps its new text only. Saves the story.
    pub(super) fn save_turn_edit(&mut self, actions: &mut Vec<Action>) {
        let Some(edit) = self.turn_edit.take() else { return };
        let Some(conversation) = self.find(edit.conversation) else { return };
        if conversation.load != Load::Loaded {
            return;
        }
        // A chat's replies are plain text: an edit is their new text.
        let chat = conversation.is_chat();
        let mut changed = false;
        let mut done = 0;
        while done < edit.slots.len() {
            // The slots of one reply are next to each other.
            let id = edit.slots[done].entry;
            let end = edit.slots[done..].iter().position(|s| s.entry != id).map_or(edit.slots.len(), |n| done + n);
            let fields: Vec<(&Slot, &str)> =
                (done..end).map(|k| (&edit.slots[k], edit.fields.text(k).trim())).collect();
            done = end;
            let Some(index) = conversation.entries.iter().position(|e| e.id == id) else { continue };
            if fields.iter().all(|(slot, text)| slot.text == *text) {
                continue;
            }
            changed = true;
            if fields.iter().all(|(_, text)| text.is_empty()) {
                // Its cost stays in the story, on the reply before it.
                let cost = conversation.entries[index].message.cost;
                conversation.forget(&(index..index + 1));
                conversation.entries.remove(index);
                carry_cost(conversation, index, cost);
                continue;
            }
            let message = &mut conversation.entries[index].message;
            if fields[0].0.character.is_some() && !chat {
                let said: Vec<(&str, &str)> =
                    fields.iter().filter_map(|(slot, text)| Some((slot.character.as_deref()?, *text))).collect();
                tools::respeak(&mut message.tool_calls, &said);
                message.content.clear();
            } else {
                fields[0].1.clone_into(&mut message.content);
                // The model sees the edited text, not the calls it replaced.
                message.tool_calls.clear();
            }
            let entry = &mut conversation.entries[index];
            entry.streaming_calls.clear();
            entry.display_key = (usize::MAX, 0, false);
        }
        if changed {
            actions.push(Action::SaveSession(conversation.to_session()));
        }
    }

    /// Sends the last prompt again: its replies become a swipe (if they
    /// showed anything) and what they changed in the story is undone.
    pub(super) fn regenerate(&mut self, actions: &mut Vec<Action>) {
        let id = self.current;
        let conversation = self.current();
        let Some((prompt, shown, _)) = conversation.swipes() else { return };
        if !conversation.settled() {
            return;
        }
        let replies = prompt + 1..conversation.entries.len();
        conversation.rewind(replies.clone());
        conversation.forget(&replies);
        // The new reply is read by the next memory review.
        let prompts = conversation.entries.iter().filter(|e| e.message.is_prompt()).count();
        if conversation.reviewed >= prompts {
            conversation.reviewed = prompts.saturating_sub(1);
        }
        let old: Vec<StoredMessage> = conversation.entries.drain(replies).map(|e| e.message).collect();
        let keep = old.iter().any(shown_reply);
        if !keep {
            // A failure is billed with the reply that replaces it.
            conversation.carried_cost += old.iter().map(StoredMessage::total_cost).sum::<f64>();
        }
        let message = &mut conversation.entries[prompt].message;
        if keep {
            message.swipes.insert(shown, old);
        }
        message.swipe = message.swipes.len();
        conversation.auto_rounds = 0;
        conversation.repairing = false;
        self.selection = None;
        self.turn_edit = None;
        self.request_reply(id, actions);
    }

    /// Shows reply `target` (from 0) of the last prompt's swipes in place
    /// of the one shown: the story rewinds what the shown one changed and
    /// makes the changes of the one swiped to. Saves the story.
    pub(super) fn swipe_to(&mut self, target: usize, actions: &mut Vec<Action>) {
        let first = self.next_id;
        let conversation = self.current();
        let Some((prompt, shown, count)) = conversation.swipes() else { return };
        if !conversation.settled() || target >= count || target == shown {
            return;
        }
        let replies = prompt + 1..conversation.entries.len();
        conversation.rewind(replies.clone());
        conversation.forget(&replies);
        let old: Vec<StoredMessage> = conversation.entries.drain(replies).map(|e| e.message).collect();
        let mut all = std::mem::take(&mut conversation.entries[prompt].message.swipes);
        // The reply shown goes back among the others, unless it only failed.
        let target = if old.iter().any(shown_reply) {
            all.insert(shown, old);
            target
        } else {
            conversation.carried_cost += old.iter().map(StoredMessage::total_cost).sum::<f64>();
            if target > shown { target - 1 } else { target }
        };
        let chosen = if target < all.len() { all.remove(target) } else { Vec::new() };
        let message = &mut conversation.entries[prompt].message;
        (message.swipes, message.swipe) = (all, target);
        let added = chosen.len() as u64;
        for (message, id) in chosen.into_iter().zip(first + 1..) {
            if let Some(change) = &message.change {
                change.redo(&mut conversation.cast, &mut conversation.scene, &mut conversation.memories);
            }
            conversation.entries.push(Entry::new(id, message));
        }
        actions.push(Action::SaveSession(conversation.to_session()));
        self.next_id += added;
        self.selection = None;
        self.turn_edit = None;
    }

    /// The arrow keys' swipe: to the previous reply of the last prompt (or
    /// greeting, before anyone wrote), or the next; past the last reply,
    /// a new one.
    pub(super) fn swipe_key(&mut self, forward: bool, actions: &mut Vec<Action>) {
        let conversation = self.current();
        if !conversation.settled() {
            return;
        }
        let step = |shown: usize| if forward { Some(shown + 1) } else { shown.checked_sub(1) };
        if let Some((shown, count)) = conversation.greetings() {
            if let Some(target) = step(shown).filter(|&t| t < count) {
                self.swipe_greeting(target, actions);
            }
            return;
        }
        let Some((prompt, shown, count)) = conversation.swipes() else { return };
        // Only while the last prompt has been answered.
        if prompt + 1 == conversation.entries.len() {
            return;
        }
        match step(shown) {
            Some(target) if target < count => self.swipe_to(target, actions),
            Some(_) => self.regenerate(actions),
            None => {}
        }
    }

    /// Shows greeting `target` (from 0) in place of the one opening the
    /// story, before anyone wrote. Saves the story.
    pub(super) fn swipe_greeting(&mut self, target: usize, actions: &mut Vec<Action>) {
        let id = self.next_id();
        let conversation = self.current();
        let Some((shown, count)) = conversation.greetings() else { return };
        if !conversation.settled() || target >= count || target == shown {
            return;
        }
        let mut current = conversation.entries.remove(0).message;
        let mut all = std::mem::take(&mut current.swipes);
        current.swipe = 0;
        all.insert(shown, vec![current]);
        // Each holds one message (see `greetings`).
        let mut chosen = all.remove(target).swap_remove(0);
        (chosen.swipes, chosen.swipe) = (all, target);
        conversation.entries.insert(0, Entry::new(id, chosen));
        actions.push(Action::SaveSession(conversation.to_session()));
        self.selection = None;
        self.turn_edit = None;
    }

    /// Copies the story as it was at the end of the turn holding entry
    /// `index` and opens the copy, to take it another way from there: what
    /// the turns after it changed is undone, in the copy alone.
    pub(super) fn branch(&mut self, index: usize, actions: &mut Vec<Action>) {
        let conversation = self.current();
        if !conversation.settled() || index >= conversation.entries.len() {
            return;
        }
        let end = turn(&conversation.entries, index).end;
        let mut session = conversation.to_session();
        let now = openrp_core::unix_now();
        (session.id, session.created, session.updated) = (openrp_core::new_id(), now, now);
        super::as_copy(&mut session);
        let copy = self.adopt(session, actions);
        self.select(copy);
        let conversation = self.current();
        let later = end..conversation.entries.len();
        if !later.is_empty() {
            conversation.unlearn(later.clone());
            conversation.rewind(later.clone());
            conversation.forget(&later);
            conversation.entries.truncate(end);
            actions.push(Action::SaveSession(conversation.to_session()));
        }
        self.stick_to_bottom = true;
    }

    /// Deletes the turn holding entry `index`: its prompt and every reply
    /// to it. The last turn's changes to the story are undone.
    pub(super) fn delete_turn(&mut self, index: usize, actions: &mut Vec<Action>) {
        let conversation = self.current();
        if !conversation.settled() || index >= conversation.entries.len() {
            return;
        }
        let turn = turn(&conversation.entries, index);
        if turn.end == conversation.entries.len() {
            conversation.rewind(turn.clone());
        }
        conversation.forget(&turn);
        let start = turn.start;
        let first_prompt = |entries: &[Entry]| {
            let first = entries.iter().find(|e| e.message.role == Role::User);
            first.map_or_default(|e| super::title_of(&e.message.content))
        };
        // A title that came from the first prompt follows the first one
        // left; one the user typed stays.
        let named_by_prompt = start == 0 && conversation.title == first_prompt(&conversation.entries);
        let cost: f64 = conversation.entries.drain(turn).map(|e| e.message.total_cost()).sum();
        carry_cost(conversation, start, cost);
        if named_by_prompt {
            conversation.title = first_prompt(&conversation.entries);
        }
        actions.push(Action::SaveSession(conversation.to_session()));
        self.selection = None;
        self.turn_edit = None;
    }
}

/// Adds `cost`, billed for messages removed at `index`, to the nearest
/// reply before it that stays, or to the next reply when there is none.
fn carry_cost(conversation: &mut Conversation, index: usize, cost: f64) {
    if cost == 0.0 {
        return;
    }
    let index = index.min(conversation.entries.len());
    let before = conversation.entries[..index].iter_mut().rev().find(|e| e.message.role == Role::Assistant);
    match before {
        Some(entry) => entry.message.cost += cost,
        None => conversation.carried_cost += cost,
    }
}

#[cfg(test)]
mod tests {
    use openrp_core::{Completion, StreamEvent, ToolCall};

    use super::*;
    use crate::chat::{Reasoning, SendJob};

    /// A story with a player, in which `prompt` was sent and answered by a
    /// speak call of `args`.
    fn answer(chat: &mut Chat, prompt: &str, args: &str) -> SendJob {
        chat.composer.insert(prompt);
        let mut actions = Vec::new();
        chat.send(&mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        complete(chat, &job, args);
        job
    }

    fn story() -> Chat {
        let mut chat = Chat::new(None, Reasoning::Auto, Vec::new());
        chat.play("w".into());
        chat.current().player = Some(openrp_core::Player { name: "Gale".into(), ..openrp_core::Player::default() });
        chat
    }

    const RUE: &str = r#"{"scene":"The woods.","introduce":[{"name":"Rue","description":"A girl from 11."}],"lines":[{"character":"Rue","text":"Hi."}]}"#;
    const THRESH: &str = r#"{"scene":"The lake.","introduce":[{"name":"Thresh","description":"Big."}],"lines":[{"character":"Thresh","text":"Yes?"}]}"#;
    const LEAVES: &str = r#"{"scene":"The lake.","lines":[{"character":"Rue","text":"Bye."}],"leave":["Rue"]}"#;

    #[test]
    fn turns_span_a_prompt_and_its_replies() {
        let mut chat = story();
        answer(&mut chat, "Hello.", RUE);
        answer(&mut chat, "Bye.", LEAVES);
        let entries = &chat.current().entries;
        assert_eq!(entries.len(), 4);
        assert_eq!((turn(entries, 0), turn(entries, 1), turn(entries, 3)), (0..2, 0..2, 2..4));
        assert_eq!(anchor(entries, &(2..4)), 3);
        assert!(has_editable(entries, &(0..2)));
    }

    #[test]
    fn delete_then_regenerate_rewinds_the_story() {
        let mut chat = story();
        answer(&mut chat, "Hello.", RUE);
        answer(&mut chat, "Bye.", LEAVES);
        assert_eq!(chat.current().scene, "The lake.");
        assert!(chat.current().cast.iter().all(|m| !m.present));

        // Deleting the last turn undoes it: Rue is back, and so is the woods.
        let mut actions = Vec::new();
        chat.delete_turn(3, &mut actions);
        let conversation = chat.current();
        assert_eq!(conversation.entries.len(), 2);
        assert_eq!(conversation.scene, "The woods.");
        assert!(conversation.cast.iter().any(|m| m.name == "Rue" && m.present));
        assert!(matches!(&actions[..], [Action::SaveSession(s)] if s.messages.len() == 2 && s.scene == "The woods."));

        // Regenerating the new last turn undoes its reply too, then asks again.
        let mut actions = Vec::new();
        chat.regenerate(&mut actions);
        let conversation = chat.current();
        assert!(conversation.cast.is_empty() && conversation.scene.is_empty(), "back to before the first reply");
        assert_eq!(conversation.entries.len(), 2, "the prompt and the reply on its way");
        assert!(conversation.busy());
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        assert_eq!(job.history.len(), 1, "only the prompt");

        // Nothing changes while a reply is on its way.
        chat.delete_turn(0, &mut actions);
        assert_eq!(chat.current().entries.len(), 2);
    }

    /// Completes `job` with a speak call of `args`.
    fn complete(chat: &mut Chat, job: &SendJob, args: &str) {
        let call = ToolCall {
            call_id: format!("c{}", job.stream),
            name: super::super::tools::SPEAK.into(),
            arguments: args.into(),
            extra: String::new(),
        };
        let completion =
            Completion { tool_calls: vec![call], usage: openrp_core::Usage::new(10, 5), ..Completion::default() };
        chat.stream_event(job.conversation, job.stream, StreamEvent::Completed(completion));
        chat.stream_end(job.conversation, job.stream, Ok(true), &mut Vec::new());
    }

    #[test]
    fn without_an_inner_life_no_thought_reaches_the_model() {
        const THINKS: &str = r#"{"scene":"The woods.","introduce":[{"name":"Rue","description":"A girl from 11."}],"messages":[{"character":"Rue","text":"Hi."}],"minds":[{"character":"Rue","mind":"Misses home."}]}"#;
        const AGAIN: &str = r#"{"scene":"","messages":[{"character":"Rue","text":"Run."}],"minds":[{"character":"Rue","mind":"Wants to flee."}]}"#;
        // All a request says: its prompt, and its input with the state.
        let sent = |job: &SendJob| format!("{}\n{:?}", job.instructions, job.input());
        let mut chat = story();
        assert!(sent(&answer(&mut chat, "Hello.", THINKS)).contains("speak's minds"));
        assert_eq!(chat.current().cast[0].mind, "Misses home.");

        let off = crate::look::Look { inner_life: crate::look::InnerLife::Off, ..crate::look::Look::default() };
        chat.set_look(off);
        let job = answer(&mut chat, "Who goes there?", AGAIN);
        let said = sent(&job);
        assert!(!job.minds && said.contains("A girl from 11.") && said.contains("The woods."));
        assert!(!said.contains("minds") && !said.contains("Misses home."), "{said}");
        // Thoughts it wrote unasked are not kept, in the cast or the call.
        let conversation = chat.current();
        assert_eq!(conversation.cast[0].mind, "Misses home.");
        let last = conversation.entries.last().expect("the reply");
        let arguments = &last.message.tool_calls[0].call.arguments;
        assert!(arguments.contains("Run.") && !arguments.contains("Wants to flee."), "{arguments}");

        // Back on, they go on from what they last had on their mind.
        chat.set_look(crate::look::Look::default());
        assert!(sent(&answer(&mut chat, "Wait.", AGAIN)).contains("- Rue: Misses home."));
        assert_eq!(chat.current().cast[0].mind, "Wants to flee.");
    }

    #[test]
    fn a_branch_knows_only_what_was_known_then() {
        let mut chat = story();
        chat.current().memories = vec!["Rue is alone.".into(), "The lake is safe.".into()];
        answer(&mut chat, "Hello.", RUE);
        let from = chat.current;
        answer(&mut chat, "Bye.", LEAVES);
        // A review read both turns: it forgets a memory and learns another.
        let mut actions = Vec::new();
        chat.review_memories(from, true, &mut actions);
        let Some(Action::ReviewMemories(job)) = actions.pop() else { panic!("no review") };
        let call = ToolCall {
            call_id: "m".into(),
            name: super::super::tools::REMEMBER.into(),
            arguments: r#"{"forget":[1],"memories":["Rue left."]}"#.into(),
            extra: String::new(),
        };
        chat.memories_reviewed(from, job.request, Ok((Some(call), openrp_core::Usage::default())), &mut Vec::new());
        assert_eq!(chat.current().memories, ["The lake is safe.", "Rue left."]);

        chat.branch(0, &mut Vec::new());
        assert_ne!(chat.current, from, "the copy is open");
        let copy = chat.current();
        assert_eq!((copy.entries.len(), copy.scene.as_str(), copy.reviewed), (2, "The woods.", 0));
        assert_eq!(copy.memories, ["Rue is alone.", "The lake is safe."]);
        assert!(copy.cast[0].present, "she has not left yet");
        // The story it came from keeps it all.
        let story = chat.find(from).expect("still there");
        assert_eq!((story.entries.len(), story.memories.len(), story.reviewed), (4, 2, 2));
        assert!(!story.cast[0].present);
    }

    /// All a request says: its prompt, and its input with the state.
    fn sent(job: &SendJob) -> String {
        format!("{}\n{:?}", job.instructions, job.input())
    }

    fn member(name: &str, description: &str) -> openrp_core::CastMember {
        openrp_core::CastMember {
            id: name.to_lowercase(),
            name: name.into(),
            description: description.into(),
            present: true,
            ..openrp_core::CastMember::default()
        }
    }

    #[test]
    fn a_new_start_tells_nothing_of_the_old_story() {
        // Whatever the first story writes down anywhere says SECRET.
        let first = [(
            "speak",
            r#"{"plan":"SECRET","scene":"The SECRET lake.","introduce":[{"name":"Prim","description":"A healer."}],"messages":[{"character":"Rue","action":"SECRET","text":"SECRET"},{"character":"Prim","text":"SECRET"}],"minds":[{"character":"Rue","mind":"SECRET"}],"leave":["Rue"],"gone":["Thresh"]}"#,
        )];
        let second = [
            ("speak", r#"{"scene":"","messages":[{"character":"Prim","text":"SECRET"}]}"#),
            ("update_character", r#"{"character":"Rue","name":"SECRET Rue","description":"Mourns Thresh. SECRET"}"#),
            ("update_character", r#"{"character":"Prim","name":"","description":"SECRET"}"#),
            ("remember", r#"{"memories":["SECRET"]}"#),
        ];
        let turn = |chat: &mut Chat, calls: &[(&str, &str)]| {
            chat.composer.insert("SECRET");
            let mut actions = Vec::new();
            chat.send(&mut actions);
            let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
            let call = |(name, arguments): &(&str, &str)| ToolCall {
                call_id: format!("{name}{}", arguments.len()),
                name: (*name).into(),
                arguments: (*arguments).into(),
                extra: String::new(),
            };
            let completion = Completion { tool_calls: calls.iter().map(call).collect(), ..Completion::default() };
            chat.stream_event(job.conversation, job.stream, StreamEvent::Completed(completion));
            chat.stream_end(job.conversation, job.stream, Ok(true), &mut actions);
        };
        for frame in [true, false] {
            let mut chat = story();
            chat.current().cast = vec![member("Rue", "A girl from 11."), member("Thresh", "Big.")];
            turn(&mut chat, &first);
            turn(&mut chat, &second);
            let old = chat.current();
            assert!(!old.cast.iter().any(|m| m.name == "Thresh") && old.cast[0].description.contains("SECRET"));
            assert!(old.memories == ["SECRET"] && old.scene.contains("SECRET"));

            let from = chat.current;
            if frame {
                chat.duplicate(from, true, &mut Vec::new());
            } else {
                chat.clear(&mut Vec::new());
            }
            assert_ne!(chat.current, from);
            let cast: Vec<(&str, &str, bool)> =
                chat.current().cast.iter().map(|m| (m.name.as_str(), m.description.as_str(), m.present)).collect();
            assert_eq!(cast, [("Rue", "A girl from 11.", true), ("Thresh", "Big.", true), ("Prim", "A healer.", true)]);
            let said = sent(&answer(&mut chat, "Hello.", RUE));
            assert!(!said.contains("SECRET") && !said.contains("# Gone"), "frame {frame}: {said}");
        }
    }

    #[test]
    fn someone_cleared_out_is_told_of_no_more() {
        let mut chat = story();
        chat.current().cast = vec![member("Rue", "A girl from 11."), member("Thresh", "Died at the SECRET lake.")];
        let first = sent(&answer(&mut chat, "Hello.", RUE));
        assert!(first.contains("SECRET"), "he is in the prompt");
        // Removed, nothing of him is sent: no turn of this story names him.
        chat.member_menu_picked(1, 2, &mut Vec::new());
        let said = sent(&answer(&mut chat, "Anyone else?", RUE));
        assert!(!said.contains("SECRET") && !said.contains("Thresh"), "{said}");
        // Someone the turns did show is said to be gone, so as not to act again.
        chat.member_menu_picked(0, 2, &mut Vec::new());
        let said = sent(&answer(&mut chat, "Hm.", THRESH));
        assert!(!said.contains("## Rue") && said.contains("never act or speak again. Rue"), "{said}");

        // A description rewritten by hand leaves nothing of the old one.
        let mut chat = story();
        chat.current().cast = vec![member("Rue", "Saw the SECRET.")];
        answer(&mut chat, "Hello.", LEAVES);
        chat.edit_member(0);
        chat.character_form().expect("open").fields.replace(1, "A girl from 11.");
        chat.submit_form(&mut Vec::new());
        assert_eq!(chat.current().cast[0].description, "A girl from 11.");
        let said = sent(&answer(&mut chat, "Again.", LEAVES));
        assert!(said.contains("A girl from 11.") && !said.contains("SECRET"), "{said}");
    }

    #[test]
    fn regenerated_replies_are_swiped_between() {
        let mut chat = story();
        answer(&mut chat, "Hello.", RUE);
        chat.current().entries[1].message.cost = 0.5;
        let mut actions = Vec::new();
        chat.regenerate(&mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        assert!(chat.current().cast.is_empty(), "the first reply's newcomer is undone");
        complete(&mut chat, &job, THRESH);
        let conversation = chat.current();
        assert_eq!(conversation.swipes(), Some((0, 1, 2)), "the new reply is the second of two");
        assert!(conversation.scene == "The lake." && conversation.cast.iter().map(|m| m.name.as_str()).eq(["Thresh"]));
        assert!(conversation.cost() >= 0.5, "the reply swiped away still counts");

        // Back to the first: its story comes back, the second's goes.
        let mut actions = Vec::new();
        chat.swipe_to(0, &mut actions);
        let conversation = chat.current();
        assert_eq!(conversation.swipes(), Some((0, 0, 2)));
        assert!(conversation.scene == "The woods." && conversation.cast.iter().map(|m| m.name.as_str()).eq(["Rue"]));
        assert!(
            matches!(&actions[..], [Action::SaveSession(s)] if s.messages[0].swipes.len() == 1 && s.messages.len() == 2)
        );
        let entry = conversation.entries.last_mut().unwrap();
        entry.refresh_display(false, crate::chat::STORY);
        assert!(entry.display.ends_with("**Rue**: Hi."), "{}", entry.display);

        // And forward again; out of range does nothing.
        chat.swipe_to(1, &mut Vec::new());
        assert!(chat.current().scene == "The lake." && chat.current().swipes() == Some((0, 1, 2)));
        chat.swipe_to(5, &mut Vec::new());
        assert_eq!(chat.current().swipes(), Some((0, 1, 2)));

        // Regenerating again adds a third; a reply that failed is not kept.
        let mut actions = Vec::new();
        chat.regenerate(&mut actions);
        let Some(Action::Send(job)) = actions.pop() else { panic!("not sent") };
        let error = openrp_core::Error::Response { code: Some("invalid_request_error".into()), message: "bad".into() };
        chat.stream_end(job.conversation, job.stream, Err(error), &mut Vec::new());
        assert_eq!(chat.current().swipes(), Some((0, 2, 3)), "two kept, the failure shown");
        chat.swipe_to(0, &mut Vec::new());
        assert_eq!(chat.current().swipes(), Some((0, 0, 2)), "the failure is dropped when swiped away");
    }

    #[test]
    fn deleting_an_earlier_turn_keeps_the_story() {
        let mut chat = story();
        answer(&mut chat, "Hello.", RUE);
        answer(&mut chat, "Bye.", LEAVES);
        let mut actions = Vec::new();
        chat.delete_turn(0, &mut actions);
        let conversation = chat.current();
        assert_eq!(conversation.entries.len(), 2);
        assert_eq!(conversation.title, "Bye.", "the title follows the first prompt left");
        assert_eq!(conversation.scene, "The lake.", "later turns build on it: nothing is undone");
        assert!(conversation.cast.iter().any(|m| m.name == "Rue"));

        // The next title is what that prompt says, as if it had been the first.
        let mut chat = story();
        answer(&mut chat, "Hello.", RUE);
        answer(&mut chat, "(whisper it) Bye.\n/ooc keep it short", LEAVES);
        chat.delete_turn(0, &mut actions);
        assert_eq!(chat.current().title, "Bye.");

        let mut chat = story();
        answer(&mut chat, "Hello.", RUE);
        answer(&mut chat, "Bye.", LEAVES);
        chat.current().title = "The long night".into();
        chat.delete_turn(0, &mut actions);
        assert_eq!(chat.current().title, "The long night", "a typed title stays");
    }

    #[test]
    fn edits_rewrite_each_characters_bubble() {
        let mut chat = story();
        let two = r#"{"scene":"The woods.","introduce":[{"name":"Rue","description":"A girl from 11."},{"name":"Thresh","description":"Her ally."}],"messages":[{"character":"Rue","text":"Hi."},{"character":"Thresh","action":"nods","text":""}]}"#;
        answer(&mut chat, "Hello.", two);
        chat.edit_turn(0);
        let edit = chat.turn_edit().expect("editing");
        let texts: Vec<(Option<&str>, &str)> =
            edit.slots.iter().map(|s| (s.character.as_deref(), s.text.as_str())).collect();
        assert_eq!(texts, [(Some("Rue"), "Hi."), (Some("Thresh"), "*nods*")], "a field per character");
        edit.fields.insert(" Changed.");
        let mut actions = Vec::new();
        chat.save_turn_edit(&mut actions);
        let prompt = chat.current().entries[0].message.clone();
        let entry = &mut chat.current().entries[1];
        entry.refresh_display(false, crate::chat::STORY);
        assert_eq!(
            entry.display,
            "*The woods.*\n\n*Rue joins the story*\n\n*Thresh joins the story*\n\n**Rue**: Hi. Changed.\n\n**Thresh**: *nods*",
            "still bubbles"
        );
        let reply = &entry.message;
        assert!(
            reply.content.is_empty() && reply.tool_calls.len() == 1 && reply.change.is_some(),
            "deleting it still undoes what it did"
        );
        assert!(matches!(&actions[..], [Action::SaveSession(_)]));
        let items = crate::chat::stream::input_items(&[prompt, reply.clone()]);
        assert!(
            matches!(&items[1], openrp_core::InputItem::ToolCall(call) if call.arguments.contains("Hi. Changed.")),
            "the model sees the edit"
        );

        // An emptied character leaves the reply; emptied entirely, it is removed.
        chat.edit_turn(1);
        chat.turn_edit().unwrap().fields = Fields::multiline(&["Bye.".to_owned(), String::new()]);
        chat.save_turn_edit(&mut actions);
        let entry = &mut chat.current().entries[1];
        entry.refresh_display(false, crate::chat::STORY);
        assert!(entry.display.ends_with("**Rue**: Bye.") && !entry.display.contains("**Thresh**"), "{}", entry.display);
        chat.edit_turn(1);
        chat.turn_edit().unwrap().fields = Fields::multiline(&[String::new()]);
        chat.save_turn_edit(&mut actions);
        assert_eq!(chat.current().entries.len(), 1);
    }

    #[test]
    fn replies_edited_into_text_read_back_as_bubbles() {
        let mut chat = story();
        answer(&mut chat, "Hello.", RUE);
        let entry = &mut chat.current().entries[1];
        entry.message.tool_calls.clear();
        "**Rue** · *waves*\n> Hi.".clone_into(&mut entry.message.content);
        chat.edit_turn(0);
        let edit = chat.turn_edit().expect("editing");
        assert_eq!(edit.slots[0].character.as_deref(), Some("Rue"));
        edit.fields.insert(" Again.");
        chat.save_turn_edit(&mut Vec::new());
        let reply = &chat.current().entries[1].message;
        assert!(
            reply.content.is_empty() && reply.tool_calls[0].call.arguments.contains("*waves* Hi. Again."),
            "now a call"
        );
    }
}
