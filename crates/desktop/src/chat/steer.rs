//! Steering: moving a story on without writing for one's character.
//!
//! The composer's Steer button (and the slash commands of the same names)
//! sends a ready instruction to the AI, as if typed out of character: the
//! scene carries on by itself, time passes, something unexpected happens,
//! someone new arrives. It stays in the story as an ordinary `/ooc`
//! message, shown grey, so it can be regenerated, swiped or deleted.
//!
//! Ideas asks the model for three things the user's character could do
//! next, which show over the composer: one clicked is typed there, to edit
//! and send. Like the message the AI writes for the user, the request is
//! billed with the next reply (see `impersonate.rs`).

use winit::window::CursorIcon;

use super::composer::Command;
use super::{Chat, Menu, MenuItem};
use crate::app::Action;
use crate::paint::{Painter, Rect, fade, mix};
use crate::theme;
use crate::ui::{Ui, icon, icon_button, id};

/// What the Steer menu offers, in order.
const STEPS: [Command; 6] =
    [Command::Go, Command::Skip, Command::Twist, Command::Arrive, Command::Ideas, Command::Roll];
/// Height of one idea over the composer.
const IDEA_H: f32 = 36.0;
/// Space between ideas, and under the last.
const IDEA_GAP: f32 = 6.0;
/// Ideas shown at most.
const IDEAS: usize = 3;
/// Longest idea, in characters; a longer one is no idea but a reply.
const IDEA_LIMIT: usize = 240;

/// What the user could do next, as the AI suggests it.
pub(super) struct Ideas {
    /// The conversation they are for.
    pub conversation: u64,
    /// Its last message: once another is, the moment is gone.
    pub after: Option<u64>,
    /// One each, as the user would write it.
    pub lines: Vec<String>,
}

/// The instruction a steering command sends (`{user}` is the user's
/// character), or `None` for one that sends nothing by itself.
fn nudge(command: Command) -> Option<&'static str> {
    Some(match command {
        Command::Go => {
            "Carry on without {user} for this reply: the others talk and act among themselves, on what they want, and \
             something comes of it. {user} only watches."
        }
        Command::Skip => {
            "Let time pass, and pick up at the next moment that matters. Show in what the characters do and say how long it \
             has been and what changed meanwhile."
        }
        Command::Twist => {
            "Something nobody expected happens now. Make it follow from what is already in the story: a secret, a threat, a \
             promise, someone's plan. It changes what everyone here has to do next."
        }
        Command::Arrive => {
            "Someone new comes into the scene now, with a reason of their own to be here and something they want from the \
             people in it."
        }
        _ => return None,
    })
}

/// Whether the message `text` is an instruction the Steer menu sent, not
/// the user's own words: it names nobody, nor the story.
pub(super) fn is_nudge(text: &str) -> bool {
    let Some(told) = text.strip_prefix("/ooc ") else { return false };
    STEPS.into_iter().filter_map(nudge).any(|nudge| match nudge.split_once("{user}") {
        Some((head, _)) => told.starts_with(head),
        None => told == nudge,
    })
}

/// The suggestions in a model's answer: one per line, without the bullets,
/// numbers and quotation marks models put around them.
pub(super) fn read_ideas(text: &str) -> Vec<String> {
    let bare = |line: &str| {
        let line = line.trim().trim_start_matches(['-', '•', '*', ' ']);
        // `1.`, `2)`, but not a sentence starting with a number.
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        let line = if digits > 0 { line[digits..].strip_prefix(['.', ')', ':']).unwrap_or(line) } else { line };
        let line = line.trim();
        // The bullet may have been the action's own opening asterisk.
        let line = if line.matches('*').count() % 2 == 1 { format!("*{line}") } else { line.to_owned() };
        match line.strip_prefix(['"', '“']).and_then(|l| l.strip_suffix(['"', '”'])) {
            Some(inner) if !inner.contains(['"', '“', '”']) => inner.trim().to_owned(),
            _ => line,
        }
    };
    let short = |line: &String| !line.is_empty() && line.chars().count() <= IDEA_LIMIT && !line.ends_with(':');
    text.lines().map(bare).filter(short).take(IDEAS).collect()
}

impl Chat {
    /// Sends the instruction of a steering `command`, leaving what is typed
    /// in the composer alone.
    pub(super) fn steer(&mut self, command: Command, actions: &mut Vec<Action>) {
        let Some(nudge) = nudge(command) else { return };
        let user = self.current().player.as_ref().map_or("the user's character".to_owned(), |p| p.name.clone());
        self.post(format!("/ooc {}", nudge.replace("{user}", &user)), actions);
    }

    /// The Steer menu's rows, and the command each runs.
    pub(super) fn steps(&self) -> Vec<(Command, MenuItem)> {
        let story = self.open_conversation().is_some_and(super::Conversation::is_story);
        STEPS
            .into_iter()
            .filter(|c| story || *c != Command::Arrive)
            .map(|command| {
                let (glyph, label) = match command {
                    Command::Go => (icon::PLAY, "Carry on without me"),
                    Command::Skip => (icon::HOURGLASS, "Let time pass"),
                    Command::Twist => (icon::SHUFFLE, "Something unexpected"),
                    Command::Arrive => (icon::DOOR, "Someone arrives"),
                    Command::Ideas => (icon::IDEA, "Give me ideas"),
                    _ => (icon::DICES, "Roll dice"),
                };
                let item = MenuItem { glyph: Some(glyph), ..MenuItem::new(label, &format!("/{}", command.name())) };
                (command, item)
            })
            .collect()
    }

    /// Puts a roll of the dice at the end of what is typed.
    pub(super) fn type_roll(&mut self) {
        // Out of character it would be an instruction, and roll nothing: it
        // goes before what is, or takes its place when nothing is yet.
        let end = self.composer.text().len();
        let at = self.composer.mark().unwrap_or(end);
        let told = !self.composer.text()[at..].trim().is_empty();
        if !told {
            self.composer.set_mark(None);
        }
        let gap = if self.composer.text()[..at].trim().is_empty() { "" } else { "\n" };
        let roll = format!("{gap}/roll d20 ");
        self.composer.set_cursor(at, false);
        self.composer.insert(&roll);
        if told {
            let cursor = self.composer.cursor();
            self.composer.insert("\n");
            self.composer.set_mark(Some(self.composer.cursor()));
            self.composer.set_cursor(cursor, false);
        }
    }

    /// The ideas for the open conversation, while they are still for the
    /// moment it is at.
    pub(super) fn ideas(&self) -> Option<&Ideas> {
        let conversation = self.open_conversation()?;
        let fits =
            |i: &&Ideas| i.conversation == conversation.id && i.after == conversation.entries.last().map(|e| e.id);
        self.ideas.as_ref().filter(fits).filter(|_| !conversation.busy())
    }

    /// Draws the Steer button at `x` of the composer's toolbar row at `y`;
    /// returns its right edge.
    pub(super) fn draw_steer(&mut self, p: &mut Painter, ui: &mut Ui, (x, y): (f32, f32)) -> f32 {
        let t = p.theme;
        let conversation = self.current();
        // There must be a moment to steer, and nothing on its way.
        if !conversation.roleplay() || conversation.busy() || conversation.entries.is_empty() {
            return x;
        }
        let open = self.menu == Some(Menu::Steer);
        let text = p.layout("Steer", theme::SMALL, None);
        let rect = Rect::new(x, y, text.width() + 40.0, 30.0);
        let hovered = ui.hovered(rect);
        let hover = ui.anim(id("steer"), hovered || open);
        p.rect(rect, fade(t.hover, hover), theme::RADIUS_SM);
        let color = mix(t.text_muted, t.text, hover);
        icon::draw(p, icon::DICES, (rect.x + 18.0, y + 15.0), 15.0, color);
        p.text(&text, rect.x + 31.0, y + (30.0 - text.height()) * 0.5, color);
        if hovered {
            ui.cursor = CursorIcon::Pointer;
            if ui.clicked(rect) {
                self.toggle_menu_at(Menu::Steer, rect);
            }
        }
        if open {
            self.menu_anchor = rect;
        }
        rect.right()
    }

    /// Draws the ideas over the composer's `card`; one clicked is typed
    /// into it. Returns the top of what is drawn: the card's without any.
    pub(super) fn draw_ideas(&mut self, p: &mut Painter, ui: &mut Ui, card: Rect) -> f32 {
        let t = p.theme;
        let Some(ideas) = self.ideas() else { return card.y };
        let lines = ideas.lines.clone();
        let top = card.y - (IDEA_H + IDEA_GAP) * lines.len() as f32 - 4.0;
        let (mut picked, mut close) = (None, false);
        for (index, line) in lines.iter().enumerate() {
            let appear = ui.appear(id(("idea", line.as_str())));
            let rect = Rect::new(card.x, top + index as f32 * (IDEA_H + IDEA_GAP), card.w, IDEA_H);
            let hovered = ui.hovered(rect);
            let hover = ui.anim(id(("idea-hover", index)), hovered);
            let fill = mix(t.surface, t.hover, hover * 0.7);
            p.bordered(
                rect,
                fade(fill, appear),
                theme::RADIUS,
                1.0,
                fade(mix(t.border, t.border_strong, hover), appear),
            );
            let ink = fade(mix(t.text_faint, t.accent, hover), appear);
            icon::draw(p, icon::ARROW_RIGHT, (rect.x + 20.0, rect.y + IDEA_H * 0.5), 14.0, ink);
            // The ideas go with one button, on the first.
            let right = if index == 0 { rect.right() - 36.0 } else { rect.right() - 12.0 };
            let mut text = p.layout(&line.replace('*', ""), theme::SMALL, None);
            text.truncate(p.fonts, right - rect.x - 38.0);
            let color = fade(mix(t.text_muted, t.text, hover), appear);
            p.text(&text, rect.x + 38.0, rect.y + (IDEA_H - text.height()) * 0.5, color);
            let shut = Rect::new(rect.right() - 32.0, rect.y + 5.0, 26.0, 26.0);
            if index == 0 && icon_button(p, ui, shut, icon::X, true) {
                close = true;
            } else if hovered {
                ui.cursor = CursorIcon::Pointer;
                if ui.clicked(rect) {
                    picked = Some(line.clone());
                }
            }
        }
        if let Some(line) = picked {
            self.composer.take();
            self.composer.insert(&line);
            close = true;
        }
        if close {
            self.ideas = None;
        }
        top
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ideas_are_read_from_whatever_a_model_writes_around_them() {
        let answer = "Here are three:\n\n1. *I slide the key across the bar.* Yours, I think.\n2) \"Who told you that?\"\n\n- I leave.\n- And a fourth.";
        assert_eq!(
            read_ideas(answer),
            ["*I slide the key across the bar.* Yours, I think.", "Who told you that?", "I leave."]
        );
        // An action's own asterisk is no bullet; a number is not always one.
        assert_eq!(read_ideas("*I nod.*\n3 coins, I say."), ["*I nod.*", "3 coins, I say."]);
        assert_eq!(read_ideas("“Go,” I say. “Now.”"), ["“Go,” I say. “Now.”"]);
        assert!(read_ideas("").is_empty() && read_ideas(&"x".repeat(900)).is_empty());
    }

    #[test]
    fn what_a_step_sends_is_nobodys_name_nor_the_storys() {
        for told in STEPS.into_iter().filter_map(nudge) {
            let sent = format!("/ooc {}", told.replace("{user}", "Gale"));
            assert!(is_nudge(&sent), "{sent}");
            assert!(crate::chat::title_of(&sent).is_empty());
        }
        assert!(!is_nudge("/ooc Bring in Cato.") && !is_nudge("Carry on without me."));
        assert_eq!(crate::chat::title_of("🎲 **7** · d20 to climb"), "🎲 7 · d20 to climb");
    }

    #[test]
    fn a_roll_is_typed_in_character() {
        let mut chat = Chat::new(None, crate::chat::Reasoning::Auto, Vec::new());
        chat.type_roll();
        assert_eq!(chat.composer.text(), "/roll d20 ");
        // OOC left on, with nothing said yet: the roll turns it off.
        chat.composer.take();
        chat.composer.set_mark(Some(0));
        chat.type_roll();
        assert_eq!((chat.composer.text(), chat.composer.mark()), ("/roll d20 ", None));
        // With an instruction after it, it goes before that.
        chat.composer.take();
        chat.composer.insert("I leap.");
        chat.composer.set_mark(Some(7));
        chat.composer.insert(" Be kind.");
        chat.type_roll();
        assert_eq!(chat.composer.text(), "I leap.\n/roll d20 \n Be kind.");
        let mark = chat.composer.mark().expect("still marked");
        assert_eq!(&chat.composer.text()[mark..], " Be kind.");
    }

    #[test]
    fn every_step_does_something() {
        for command in STEPS {
            let sends = nudge(command).is_some();
            assert!(sends || matches!(command, Command::Ideas | Command::Roll), "{command:?}");
        }
    }
}
