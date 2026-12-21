//! Worn phrases: what the latest replies said again and again.
//!
//! A model that wrote "a slow smile spreads" once finds it in its own
//! history and writes it once more, and small models fall into it soonest.
//! Telling it not to repeat itself does little; naming the very words does.
//! So before a request the latest replies are read for phrases several of
//! them share, and those are listed as used up.

use std::collections::{HashMap, HashSet};

/// The latest replies read.
pub(super) const REPLIES: usize = 8;
/// Most phrases named at once.
const PHRASES: usize = 6;
/// Shortest and longest phrase looked for, in words.
const WORDS: std::ops::RangeInclusive<usize> = 3..=7;

/// Words a phrase can hold any number of and still say nothing.
const FILLER: &[&str] = &[
    "a", "about", "an", "and", "are", "as", "at", "be", "but", "by", "can", "do", "don't", "for", "from", "had", "has",
    "have", "he", "her", "him", "his", "i", "i'm", "if", "in", "is", "it", "it's", "me", "my", "no", "not", "of", "on",
    "or", "out", "she", "so", "that", "the", "their", "them", "then", "there", "they", "this", "to", "was", "we",
    "what", "with", "would", "you", "your",
];

/// The phrases at least three of `replies` share (two, for five words or
/// more), the most used and longest first, in lower case.
pub(super) fn worn(replies: &[String]) -> Vec<String> {
    let mut used: HashMap<String, usize> = HashMap::new();
    for reply in replies {
        let mut here: HashSet<String> = HashSet::new();
        let reply = reply.to_lowercase().replace('’', "'");
        // A phrase never runs over a comma, a full stop or a change of voice.
        for clause in reply.split(|c: char| !(c.is_alphanumeric() || matches!(c, ' ' | '\'' | '-'))) {
            let words: Vec<&str> = clause.split_whitespace().collect();
            for length in WORDS {
                for phrase in words.windows(length) {
                    let telling = phrase.iter().filter(|w| FILLER.binary_search(w).is_err()).count();
                    if telling >= 2 {
                        here.insert(phrase.join(" "));
                    }
                }
            }
        }
        for phrase in here {
            *used.entry(phrase).or_default() += 1;
        }
    }
    let long = |phrase: &str| phrase.split(' ').count();
    let mut found: Vec<(String, usize)> =
        used.into_iter().filter(|(phrase, times)| *times >= if long(phrase) >= 5 { 2 } else { 3 }).collect();
    found.sort_by(|(a, m), (b, n)| (n * long(b)).cmp(&(m * long(a))).then_with(|| a.cmp(b)));
    let mut kept: Vec<String> = Vec::new();
    for (phrase, _) in found {
        // Part of one already named, or the same one shifted by a word.
        let same = |other: &String| {
            let shared = phrase.split(' ').filter(|w| other.split(' ').any(|o| o == *w)).count();
            shared * 3 >= long(&phrase) * 2
        };
        if !kept.iter().any(same) {
            kept.push(phrase);
        }
        if kept.len() == PHRASES {
            break;
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filler_is_sorted_for_the_search() {
        assert!(FILLER.is_sorted());
    }

    #[test]
    fn phrases_replies_share_are_worn_out() {
        let replies = [
            "*A slow smile spreads across her face.* You came back.",
            "*She sets the lamp down.* I did not think you would.",
            "*A slow smile spreads across his face, unhurried.* Sit.",
            "The rain has not stopped. *Her jaw tightens at the thought.*",
            "*Her jaw tightens.* Ask me something else.",
            "Fine. *Her jaw tightens again.*",
        ]
        .map(str::to_owned);
        let worn = worn(&replies);
        assert_eq!(worn.len(), 2, "{worn:?}");
        assert!(worn.iter().any(|w| w.starts_with("a slow smile spreads")));
        assert!(worn.iter().any(|w| w == "her jaw tightens"));
    }

    #[test]
    fn plain_language_is_not_worn_out() {
        // Said once a reply, however often in it; and words that say nothing.
        let once = ["Come here, come here now, little fox. Come here now, little fox.".to_owned()];
        assert!(worn(&once).is_empty());
        let filler = ["It is not that I have to do it.", "It is not that I would.", "It is not that."];
        assert!(worn(&filler.map(str::to_owned)).is_empty());
        assert!(worn(&[]).is_empty());
    }
}
