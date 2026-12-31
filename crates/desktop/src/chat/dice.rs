//! Dice: a line of a message starting with `/roll` is rolled as it is sent.
//!
//! `/roll`, `/roll d20 pick the lock` or `/roll 2d6+3` becomes a line
//! showing what fell and what that means, and an out-of-character note
//! (not shown: [`without_note`]) tells the model how it goes. Both luck and
//! the verdict are the app's: a model left to judge a number leans towards
//! failure, small ones above all.

use std::fmt::Write as _;
use std::hash::{BuildHasher, RandomState};

/// Most dice in one roll.
const MAX_DICE: u32 = 20;
/// Most sides a die has.
const MAX_SIDES: u32 = 1000;
/// Largest number added to a roll.
const MAX_BONUS: i64 = 1000;

/// How the note to the model starts.
const NOTE: &str = "The dice were rolled";
/// How it started up to 0.4.1, in messages saved since.
const OLD_NOTE: &str = "The dice are rolled: ";
/// How it ends, after how each roll goes.
const SHOW: &str = "That is decided: show it in what happens, without mentioning dice or numbers.";

/// How what was rolled for goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Disaster,
    Failure,
    Partial,
    Success,
    Triumph,
}

impl Outcome {
    /// As shown after the roll. Not capitalised, or it would be read as the
    /// name of someone new (`names::unknown`).
    fn label(self) -> &'static str {
        match self {
            Self::Disaster => "critical failure",
            Self::Failure => "failure",
            Self::Partial => "partial success",
            Self::Success => "success",
            Self::Triumph => "critical success",
        }
    }

    /// As the model is told.
    fn told(self) -> &'static str {
        match self {
            Self::Disaster => "it goes as badly as it could",
            Self::Failure => "it fails",
            Self::Partial => "it works only in part, or at a cost",
            Self::Success => "it succeeds",
            Self::Triumph => "it succeeds better than anyone hoped",
        }
    }
}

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

    /// What it means that the dice fell as `sum`, before the bonus: on a d20,
    /// 1 is a disaster, up to 7 a failure, up to 12 a partial success, below
    /// 20 a success and 20 a triumph. A bonus counts: it is added to what
    /// fell, not to what could have.
    fn outcome(self, sum: i64) -> Outcome {
        let (low, high) = (i64::from(self.count), i64::from(self.count * self.sides));
        // The extremes are worth their name only where they are rare: not on
        // a coin or a d6.
        let rare = f64::from(self.sides).powf(f64::from(self.count)) >= 20.0;
        let part = (sum + self.bonus - low) as f64 / (high - low) as f64;
        match part {
            _ if rare && sum == low => Outcome::Disaster,
            _ if rare && sum == high => Outcome::Triumph,
            ..0.35 => Outcome::Failure,
            ..0.6 => Outcome::Partial,
            _ => Outcome::Success,
        }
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
/// those lines showing what fell, and the note for the model last (on a line
/// of the message's own `/ooc` line when it has one). A message without any comes
/// back as it was.
pub(super) fn roll_with(text: &str, mut random: impl FnMut() -> u64) -> String {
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
        let sum = fell.iter().sum::<i64>();
        let outcome = dice.outcome(sum);
        let mut shown = String::from("🎲 ");
        if !what.is_empty() {
            let _ = write!(shown, "{what}: ");
        }
        let _ = write!(shown, "**{}** · {}", sum + dice.bonus, dice.name());
        if dice.count > 1 || dice.bonus != 0 {
            let fell: Vec<String> = fell.iter().map(i64::to_string).collect();
            let _ = write!(shown, " [{}]", fell.join(", "));
        }
        let _ = write!(shown, " · {}", outcome.label());
        lines.push(shown);
        let what = if what.is_empty() { String::new() } else { format!(" for \"{what}\"") };
        notes.push(format!("{NOTE}{what}: {}.", outcome.told()));
    }
    if notes.is_empty() {
        return text.to_owned();
    }
    let sent = lines.join("\n");
    let own = super::tools::split_ooc(&sent).1.is_some();
    format!("{sent}\n{}{} {SHOW}", if own { "" } else { "/ooc " }, notes.join(" "))
}

/// The out-of-character `instruction` of a message without the note a roll
/// left in it for the model: what the user wrote themselves.
pub(super) fn without_note(instruction: &str) -> &str {
    let mut end = 0;
    for line in instruction.split_inclusive('\n') {
        if line.starts_with(NOTE) || line.starts_with(OLD_NOTE) {
            break;
        }
        end += line.len();
    }
    instruction[..end].trim_end()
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
    use crate::chat::{names, tools};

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
        assert_eq!(said, "I kneel by the door.\n🎲 pick the lock: **12** · 2d6+3 [4, 5] · success");
        assert_eq!(note, Some(format!("The dice were rolled for \"pick the lock\": it succeeds. {SHOW}").as_str()));
        // Without dice named, a d20; what follows is what it is for.
        assert!(roll_with("/roll sneak past", &mut random).starts_with("🎲 sneak past: **6** · d20 · failure\n/ooc "));
        assert!(roll_with("/roll", &mut random).starts_with("🎲 **7** · d20 · failure\n"));
        // An instruction of the user's own takes the note in.
        let both = roll_with("/roll\n/ooc Keep it short.", &mut random);
        assert!(tools::split_ooc(&both).1.is_some_and(|n| n.starts_with("Keep it short.\nThe dice were rolled: ")));
        for plain in ["I roll the dice.", "/rolling", "/ooc wait\n/roll d6"] {
            assert_eq!(roll_with(plain, || 0), plain);
        }
    }

    #[test]
    fn the_note_is_the_models_alone() {
        let sent = roll_with("I jump.\n/roll d20", || 13);
        assert_eq!(tools::user_display(&sent), "I jump.\n🎲 **14** · d20 · success");
        let both = tools::user_display(&roll_with("/roll\n/ooc Keep it short.", || 13));
        assert!(both.contains("Keep it short.") && !both.contains("dice"), "{both}");
        // As 0.4.1 saved it.
        let old = "🎲 **14** · d20\n/ooc The dice are rolled: 14, where 1 is the worst possible and 20 the best. Let \
            that decide how it goes, and show it in what happens without mentioning dice or numbers.";
        assert_eq!(tools::user_display(old), "🎲 **14** · d20");
        // And what is shown names nobody who might be taken for a newcomer.
        for fell in 0..20 {
            let sent = roll_with("/roll", || fell);
            let names = names::unknown(&tools::spoken(&sent), &[], None);
            assert!(names.is_empty(), "{names:?}");
        }
    }

    #[test]
    fn outcomes_are_even_handed() {
        let of = |dice: &str, sum| Dice::parse(dice).expect(dice).outcome(sum);
        let d20: Vec<Outcome> = (1..=20).map(|n| of("d20", n)).collect();
        let count = |outcome| d20.iter().filter(|o| **o == outcome).count();
        assert_eq!((d20[0], d20[19]), (Outcome::Disaster, Outcome::Triumph));
        assert_eq!([Outcome::Failure, Outcome::Partial, Outcome::Success].map(count), [6, 5, 7]);
        // A bonus helps and a penalty hurts, but neither undoes an extreme.
        assert_eq!((of("d20+5", 7), of("d20-5", 14)), (Outcome::Partial, Outcome::Partial));
        assert_eq!((of("d20+99", 1), of("d20-99", 20)), (Outcome::Disaster, Outcome::Triumph));
        // A coin and a d6 have no extremes worth the name.
        assert_eq!((of("d2", 1), of("d2", 2)), (Outcome::Failure, Outcome::Success));
        assert_eq!((of("d6", 1), of("d6", 6)), (Outcome::Failure, Outcome::Success));
    }

    #[test]
    fn every_side_falls_as_often() {
        // Each roll is its own, as each message sent is.
        let mut fell = [0_u32; 20];
        for _ in 0..40_000 {
            let sent = roll("/roll");
            let number = sent.split("**").nth(1).and_then(|n| n.parse::<usize>().ok()).expect("a number");
            fell[number - 1] += 1;
        }
        // 2000 each, give or take; 300 is almost seven standard deviations.
        assert!(fell.iter().all(|n| n.abs_diff(2000) < 300), "{fell:?}");
    }
}
