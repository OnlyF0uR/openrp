//! Dice: a line of a message starting with `/roll` is rolled as it is sent.
//!
//! `/roll`, `/roll d20 pick the lock` or `/roll 2d6+3` becomes a line
//! showing what fell, and an out-of-character note has the model let the
//! roll decide, so luck is the app's and never the model's to invent.

use std::fmt::Write as _;
use std::hash::{BuildHasher, RandomState};

/// Most dice in one roll.
const MAX_DICE: u32 = 20;
/// Most sides a die has.
const MAX_SIDES: u32 = 1000;
/// Largest number added to a roll.
const MAX_BONUS: i64 = 1000;

/// What the model is told of a roll: `{total}` between `{low}` and `{high}`.
const JUDGE: &str = "The dice are rolled: {total}, where {low} is the worst possible and {high} the best. Let that decide \
    how it goes, and show it in what happens without mentioning dice or numbers.";

/// Dice to roll: `count` of `sides`, plus `bonus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Dice {
    count: u32,
    sides: u32,
    bonus: i64,
}

impl Dice {
    /// Reads `2d6+3`, `d20` or `d%`; `None` for anything else, or for more
    /// than is sensible.
    fn parse(text: &str) -> Option<Self> {
        let text = text.to_ascii_lowercase();
        let (count, rest) = text.split_once('d')?;
        let count = if count.is_empty() { 1 } else { count.parse().ok()? };
        let (sides, bonus) = match rest.find(['+', '-']) {
            Some(at) => (&rest[..at], rest[at..].parse::<i64>().ok()?),
            None => (rest, 0),
        };
        let sides = if sides == "%" { 100 } else { sides.parse().ok()? };
        let sensible = (1..=MAX_DICE).contains(&count)
            && (2..=MAX_SIDES).contains(&sides)
            && (-MAX_BONUS..=MAX_BONUS).contains(&bonus);
        sensible.then_some(Self { count, sides, bonus })
    }

    /// The dice as written: `2d6+3`.
    fn name(self) -> String {
        let count = if self.count == 1 { String::new() } else { self.count.to_string() };
        let bonus = if self.bonus == 0 { String::new() } else { format!("{:+}", self.bonus) };
        format!("{count}d{}{bonus}", self.sides)
    }
}

/// Rolls what the lines of `text` starting with `/roll` ask for, with
/// `random` giving each die's number, and returns the message to send:
/// those lines showing what fell, and the note for the model last (in the
/// message's own `/ooc` line when it has one). A message without any comes
/// back as it was.
fn roll_with(text: &str, mut random: impl FnMut() -> u64) -> String {
    let mut lines = Vec::new();
    let mut notes = Vec::new();
    for line in text.lines() {
        let asked = line.trim_start().strip_prefix("/roll").filter(|r| r.is_empty() || r.starts_with(' '));
        // What comes after `/ooc` is an instruction, dice or not.
        let Some(asked) = asked.filter(|_| super::tools::split_ooc(&lines.join("\n")).1.is_none()) else {
            lines.push(line.to_owned());
            continue;
        };
        let asked = asked.trim();
        let (first, rest) = asked.split_once(' ').unwrap_or((asked, ""));
        let (dice, what) = match Dice::parse(first) {
            Some(dice) => (dice, rest.trim()),
            None => (Dice { count: 1, sides: 20, bonus: 0 }, asked),
        };
        let fell: Vec<i64> =
            (0..dice.count).map(|_| i64::try_from(random() % u64::from(dice.sides)).unwrap_or(0) + 1).collect();
        let total = fell.iter().sum::<i64>() + dice.bonus;
        let mut shown = String::from("🎲 ");
        if !what.is_empty() {
            let _ = write!(shown, "{what}: ");
        }
        let _ = write!(shown, "**{total}** · {}", dice.name());
        if dice.count > 1 || dice.bonus != 0 {
            let fell: Vec<String> = fell.iter().map(i64::to_string).collect();
            let _ = write!(shown, " [{}]", fell.join(", "));
        }
        lines.push(shown);
        let (low, high) = (i64::from(dice.count) + dice.bonus, i64::from(dice.count * dice.sides) + dice.bonus);
        let note = JUDGE.replace("{total}", &total.to_string());
        notes.push(note.replace("{low}", &low.to_string()).replace("{high}", &high.to_string()));
    }
    if notes.is_empty() {
        return text.to_owned();
    }
    let sent = lines.join("\n");
    let own = super::tools::split_ooc(&sent).1.is_some();
    format!("{sent}\n{}{}", if own { "" } else { "/ooc " }, notes.join(" "))
}

/// [`roll_with`] chance itself.
pub(super) fn roll(text: &str) -> String {
    let state = RandomState::new();
    let mut count = 0_u64;
    roll_with(text, || {
        count += 1;
        state.hash_one(count)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::tools;

    #[test]
    fn dice_are_read() {
        let dice = |count, sides, bonus| Some(Dice { count, sides, bonus });
        assert_eq!(Dice::parse("d20"), dice(1, 20, 0));
        assert_eq!(Dice::parse("2D6+3"), dice(2, 6, 3));
        assert_eq!(Dice::parse("d%-5"), dice(1, 100, -5));
        for bad in ["", "d", "20", "d1", "0d6", "99d6", "d20+", "d20+x", "d9999999999999", "-1d6", "d🎲"] {
            assert_eq!(Dice::parse(bad), None, "{bad}");
        }
        assert_eq!(Dice { count: 2, sides: 6, bonus: -1 }.name(), "2d6-1");
    }

    #[test]
    fn rolls_show_what_fell_and_tell_the_model() {
        let mut next = 2;
        let mut random = || {
            next += 1;
            next
        };
        let sent = roll_with("I kneel by the door.\n/roll 2d6+3 pick the lock", &mut random);
        let (said, note) = tools::split_ooc(&sent);
        assert_eq!(said, "I kneel by the door.\n🎲 pick the lock: **12** · 2d6+3 [4, 5]");
        assert!(note.is_some_and(|n| n.contains("12, where 5 is the worst possible and 15 the best")));
        // Without dice named, a d20; what follows is what it is for.
        assert!(roll_with("/roll sneak past", &mut random).starts_with("🎲 sneak past: **6** · d20\n/ooc "));
        assert!(roll_with("/roll", &mut random).starts_with("🎲 **7** · d20\n"));
        // An instruction of the user's own takes the note in.
        let both = roll_with("/roll\n/ooc Keep it short.", &mut random);
        assert!(tools::split_ooc(&both).1.is_some_and(|n| n.starts_with("Keep it short.\nThe dice are rolled")));
        for plain in ["I roll the dice.", "/rolling", "/ooc wait\n/roll d6"] {
            assert_eq!(roll_with(plain, || 0), plain);
        }
    }

    #[test]
    fn chance_stays_on_the_die() {
        let totals: std::collections::HashSet<String> = (0..200).map(|_| roll("/roll d6")).collect();
        assert!(totals.len() > 1 && totals.len() <= 6, "{totals:?}");
    }
}
