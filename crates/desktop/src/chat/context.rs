//! What the model reads: a panel under the header's token count that shows
//! what the next request is made of (the rules, the world and cast, what is
//! remembered, the turns word for word), how close the story is to its next
//! summary, and how much of the last request the provider's cache served.
//!
//! The parts are estimated from their length, as every provider counts
//! tokens its own way and tells only the total.

use openrp_core::{CastMember, InputItem, StoredMessage, Usage};

use super::stream::{chat_prompt, forget_minds, input_items, story_prompt};
use super::{Chat, Conversation, group_digits, tool_definitions};
use crate::paint::{Painter, Rect};
use crate::theme;
use crate::ui::Ui;

/// Width of the panel.
const WIDTH: f32 = 348.0;
/// Height of a part's row.
const ROW: f32 = 26.0;

/// What the next request is made of.
pub(super) struct Context {
    /// What it was measured of (see [`measured`]).
    key: Key,
    /// Each part's name and its tokens, about.
    parts: Vec<(&'static str, u64)>,
    /// Tokens at which the story is summarised.
    limit: u64,
    /// What the latest reply was billed for.
    last: Option<Usage>,
}

/// About how many tokens `text` takes: four characters each in alphabets,
/// one or so in scripts written without spaces.
fn tokens(text: &str) -> u64 {
    let (mut narrow, mut wide) = (0_u64, 0_u64);
    for c in text.chars() {
        if c >= '\u{2e80}' { wide += 1 } else { narrow += 1 }
    }
    narrow.div_ceil(4) + wide
}

/// About how many tokens the tools of a `story` take, asking for the
/// characters' `minds` or not; a chat has none.
fn tool_tokens(story: bool, minds: bool) -> u64 {
    let tools = if story { tool_definitions(minds) } else { Vec::new() };
    tools.iter().map(|(name, about, schema)| tokens(name) + tokens(about) + tokens(&schema.to_string())).sum()
}

/// A conversation, how many messages it had, its last and whether a reply
/// was on its way: when one of them changes, it is measured again.
type Key = (u64, usize, Option<u64>, bool);

/// The [`Key`] of `conversation` as it is now.
fn measured(conversation: &Conversation) -> Key {
    let entries = &conversation.entries;
    (conversation.id, entries.len(), entries.last().map(|e| e.id), conversation.busy())
}

impl Chat {
    /// About how many tokens of conversation `id`'s next request are there
    /// whatever was said: its prompt, tools and story state.
    pub(super) fn fixed_tokens(&self, id: u64) -> u64 {
        let story = self.conversations.iter().any(|c| c.id == id && c.is_story());
        tokens(&self.instructions(id))
            + tool_tokens(story, self.look.minds())
            + tokens(&self.state(id).unwrap_or_default())
    }

    /// Measures the open conversation's next request.
    fn measure_context(&self) -> Option<Context> {
        let conversation = self.open_conversation()?;
        let (id, story, minds) = (conversation.id, conversation.is_story(), self.look.minds());
        // The rules are the prompt of a story, or a chat, with nobody in it.
        let bare = if story {
            story_prompt(Some(("", "", &[])), None, &[], minds)
        } else {
            chat_prompt(&CastMember::default(), None, None)
        };
        let rules = tokens(&bare);
        let people = tokens(&self.instructions(id)).saturating_sub(rules);
        let tools = tool_tokens(story, minds);
        let history: Vec<StoredMessage> = conversation.entries.iter().map(|e| e.message.clone()).collect();
        let mut items = input_items(&history);
        if !minds {
            forget_minds(&mut items);
        }
        let turns: u64 = items
            .iter()
            .map(|item| match item {
                InputItem::Message { text, .. } | InputItem::ToolOutput { output: text, .. } => tokens(text),
                InputItem::ToolCall(call) => tokens(&call.arguments),
            })
            .sum();
        // What rides on the latest message, taken apart.
        let past = self.past(conversation);
        let brought = |texts: &[String]| texts.iter().map(|text| tokens(text)).sum::<u64>();
        let (memories, recalled, lore) = (brought(&past.memories), brought(&past.recalled), brought(&past.lore));
        let notes = tokens(&self.state(id).unwrap_or_default()).saturating_sub(memories + recalled + lore);
        let parts = [
            (if story { "Rules and tools" } else { "Rules" }, rules + tools),
            (if story { "World and cast" } else { "Who you both are" }, people),
            ("The conversation", turns),
            ("Memories", memories),
            ("Recalled moments", recalled),
            ("Lore in play", lore),
            ("Scene and direction", notes),
        ];
        let billed = |m: &&StoredMessage| m.is_reply() && m.usage.input_tokens > 0;
        Some(Context {
            key: measured(conversation),
            parts: parts.into_iter().filter(|(_, n)| *n > 0).collect(),
            limit: self.summary_limit(id),
            last: history.iter().rev().find(billed).map(|m| m.usage),
        })
    }

    /// Draws the panel under its anchor (the header's token count), measured
    /// when it opens and whenever a message came since.
    #[allow(clippy::many_single_char_names, reason = "coordinates and sizes, named as everywhere in the drawing code")]
    pub(super) fn draw_context(&mut self, p: &mut Painter, ui: &mut Ui) {
        let t = p.theme;
        let Some(key) = self.open_conversation().map(measured) else { return };
        if self.context.as_ref().is_none_or(|c| c.key != key) {
            self.context = self.measure_context();
        }
        let Some(context) = &self.context else { return };
        let total: u64 = context.parts.iter().map(|(_, n)| n).sum();
        let anchor = self.menu_anchor;
        let foot = match context.last {
            Some(last) if last.cached_tokens > 0 => {
                let share = last.cached_tokens.saturating_mul(100) / last.input_tokens.max(1);
                format!(
                    "{}% of the last request came from the provider's cache, at a fraction of the price.",
                    share.min(100)
                )
            }
            _ => "The start of the prompt stays the same from turn to turn, so providers that cache it can.".to_owned(),
        };
        let full = format!(
            "Past {} tokens, earlier turns become a summary. The latest stay word for word, and what matters from the rest is \
             recalled.",
            group_digits(context.limit)
        );
        let inner = WIDTH - 36.0;
        let (full, foot) = (p.layout(&full, theme::SMALL, Some(inner)), p.layout(&foot, theme::SMALL, Some(inner)));
        let rows = context.parts.len() as f32 * ROW;
        let height = 16.0 + 24.0 + 8.0 + 8.0 + 14.0 + rows + 10.0 + full.height() + 8.0 + foot.height() + 16.0;
        let x = (anchor.right() - WIDTH).max(8.0).min(p.clip().right() - WIDTH - 8.0);
        let area = Rect::new(x.round(), anchor.bottom() + 6.0, WIDTH, height);
        self.menu_rect = Some(area);
        p.shadow(Rect::new(area.x, area.y + 8.0, area.w, area.h), t.shadow, theme::RADIUS, 24.0);
        p.bordered(area, t.surface, theme::RADIUS, 1.0, t.border_strong);
        let left = area.x + 18.0;
        let mut y = area.y + 16.0;
        p.label("What the AI reads", theme::LABEL, left, y, t.text);
        let sum = p.layout(&format!("about {} tokens", group_digits(total)), theme::SMALL, None);
        p.text(&sum, left + inner - sum.width(), y, t.text_muted);
        y += 24.0 + 8.0;

        // The whole bar is what fits before a summary.
        let bar = Rect::new(left, y, inner, 8.0);
        p.rect(bar, t.hover, 4.0);
        let scale = inner / total.max(context.limit).max(1) as f32;
        let mut at = left;
        for (index, (_, count)) in context.parts.iter().enumerate() {
            let w = (*count as f32 * scale).max(2.0).min(left + inner - at);
            p.rect(Rect::new(at, bar.y, (w - 1.0).max(1.0), bar.h), theme::part_color(&t, index), 2.0);
            at += w;
        }
        y += 8.0 + 14.0;
        for (index, (name, count)) in context.parts.iter().enumerate() {
            p.rect(Rect::new(left, y + ROW * 0.5 - 4.0, 8.0, 8.0), theme::part_color(&t, index), 2.5);
            p.label(name, theme::SMALL, left + 18.0, y + 4.0, t.text);
            let count = p.layout(&group_digits(*count), theme::SMALL, None);
            p.text(&count, left + inner - count.width(), y + 4.0, t.text_muted);
            y += ROW;
        }
        y += 10.0;
        p.text(&full, left, y, t.text_faint);
        y += full.height() + 8.0;
        p.text(&foot, left, y, t.text_faint);
        if ui.released && !area.contains(ui.press_pos) && !anchor.contains(ui.press_pos) {
            self.close_menu();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tokens;

    #[test]
    fn tokens_are_estimated_by_script() {
        assert_eq!(tokens(""), 0);
        assert_eq!(tokens("A lamp swings."), 4);
        assert_eq!(tokens("灯台の鍵"), 4, "wide scripts take about a token a character");
    }
}
