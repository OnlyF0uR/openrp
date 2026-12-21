//! Recall: what the story still knows after a summary replaced its turns.
//!
//! A summary keeps the plot and loses the detail: the exact words of a
//! promise, what was on the table. The turns it replaced stay in the
//! session, so before every request they are searched for what the latest
//! ones talk about, and the few that match best ride word for word on the
//! notes the model reads last. The memories go through the same search
//! once there are too many to send them all.
//!
//! The search is BM25 over folded words: no model, no embeddings, nothing
//! leaves the machine, and it takes no tokens to find what it finds.

use std::collections::{HashMap, HashSet};

/// Most passages recalled for a request.
const PASSAGES: usize = 3;
/// Most characters a recalled passage keeps, around what matched.
const PASSAGE_CHARS: usize = 900;
/// Different words of the query a passage must hold: one shared word is
/// chance, not a memory.
const MIN_SHARED: usize = 2;
/// Most characters of memories sent; past it, those that matter now.
// ponytail: fixed, in characters; make it a setting if people keep
// hundreds of memories on models with large windows.
const MEMORY_BUDGET: usize = 6_000;
/// The latest memories always sent, whatever they are about.
const LATEST_MEMORIES: usize = 6;

/// Words that say nothing about what a passage is about.
const COMMON: &[&str] = &[
    "about", "after", "again", "all", "and", "any", "are", "back", "been", "before", "but", "can", "could", "did",
    "does", "down", "eyes", "for", "from", "get", "had", "hand", "has", "have", "her", "here", "him", "his", "how",
    "into", "its", "just", "know", "like", "look", "make", "more", "not", "now", "off", "one", "only", "our", "out",
    "over", "she", "should", "some", "still", "than", "that", "the", "their", "them", "then", "there", "they", "this",
    "through", "too", "voice", "want", "was", "way", "were", "what", "when", "where", "who", "why", "will", "with",
    "would", "you", "your",
];

/// The words of `text` a search goes by: lower case, without the common
/// ones, each cut to its stem as far as English endings go, so "promised"
/// finds "promise". Scripts without spaces are taken as pairs of letters.
fn terms(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for word in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        let word = word.to_lowercase();
        if word.chars().next().is_some_and(|c| c >= '\u{2e80}') {
            let letters: Vec<char> = word.chars().collect();
            found.extend(letters.windows(2).map(|pair| pair.iter().collect::<String>()));
            continue;
        }
        if word.chars().count() < 3 || COMMON.binary_search(&word.as_str()).is_ok() {
            continue;
        }
        found.push(stem(&word).to_owned());
    }
    found
}

/// `word` without a plural or verb ending, when enough of it is left.
fn stem(word: &str) -> &str {
    for ending in ["ing", "ed", "es", "s", "e"] {
        if let Some(rest) = word.strip_suffix(ending)
            && rest.chars().count() >= 4
        {
            return rest;
        }
    }
    word
}

/// How well each of `texts` matches `query` (BM25), with how many different
/// words of it each holds.
fn scores(texts: &[&str], query: &str) -> Vec<(f32, usize)> {
    let wanted: HashSet<String> = terms(query).into_iter().collect();
    let words: Vec<Vec<String>> = texts.iter().map(|t| terms(t)).collect();
    let mut holding: HashMap<&str, usize> = HashMap::new();
    for text in &words {
        let distinct: HashSet<&str> = text.iter().map(String::as_str).filter(|w| wanted.contains(*w)).collect();
        for word in distinct {
            *holding.entry(word).or_default() += 1;
        }
    }
    let count = texts.len() as f32;
    let average = (words.iter().map(Vec::len).sum::<usize>() as f32 / count.max(1.0)).max(1.0);
    words
        .iter()
        .map(|text| {
            let mut times: HashMap<&str, f32> = HashMap::new();
            for word in text.iter().filter(|w| wanted.contains(*w)) {
                *times.entry(word).or_default() += 1.0;
            }
            // In a fixed order, so equal texts score exactly the same.
            let mut found: Vec<(&str, f32)> = times.into_iter().collect();
            found.sort_unstable_by(|a, b| a.0.cmp(b.0));
            let length = 0.25 + 0.75 * text.len() as f32 / average;
            let score = found.iter().map(|(word, n)| {
                let holding = holding.get(word).copied().unwrap_or(1) as f32;
                let rarity = ((count - holding + 0.5) / (holding + 0.5) + 1.0).ln();
                rarity * n * 2.2 / (n + 1.2 * length)
            });
            (score.sum(), found.len())
        })
        .collect()
}

/// The `passages` (turns a summary replaced, oldest first) that what is
/// going on now (`query`) calls back, in the order they happened, each cut
/// around what matched.
pub(super) fn recalled(passages: &[String], query: &str) -> Vec<String> {
    let texts: Vec<&str> = passages.iter().map(String::as_str).collect();
    let scores = scores(&texts, query);
    let mut ranked: Vec<usize> = (0..texts.len()).filter(|&i| scores[i].1 >= MIN_SHARED).collect();
    ranked.sort_by(|&a, &b| scores[b].0.total_cmp(&scores[a].0));
    // What matches half as well as the best is about something else.
    let best = ranked.first().map_or(0.0, |&i| scores[i].0);
    ranked.retain(|&i| scores[i].0 >= best * 0.5);
    ranked.truncate(PASSAGES);
    ranked.sort_unstable();
    let wanted: HashSet<String> = terms(query).into_iter().collect();
    ranked.into_iter().map(|i| around(texts[i], &wanted)).collect()
}

/// `text` cut to [`PASSAGE_CHARS`] of whole lines, from the first line that
/// holds a word of `wanted`.
fn around(text: &str, wanted: &HashSet<String>) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if text.chars().count() <= PASSAGE_CHARS {
        return lines.join("\n");
    }
    let hits = |line: &&str| terms(line).iter().filter(|w| wanted.contains(*w)).count();
    let most = lines.iter().map(hits).max().unwrap_or(0);
    let from = lines.iter().position(|l| hits(l) == most).unwrap_or(0);
    // The line before it is often what it answers.
    let from = from.saturating_sub(1);
    let mut out = if from > 0 { "…".to_owned() } else { String::new() };
    let mut left = PASSAGE_CHARS;
    for line in &lines[from..] {
        if !out.is_empty() {
            out.push('\n');
        }
        let length = line.chars().count();
        if length > left {
            out.extend(line.chars().take(left));
            out.push('…');
            break;
        }
        out.push_str(line);
        left -= length;
    }
    out
}

/// The memories to send with a request about `query`, in their order: all
/// of them while they fit, otherwise the latest and those it calls for.
pub(super) fn relevant(memories: &[String], query: &str) -> Vec<String> {
    let size = |m: &String| m.chars().count();
    if memories.iter().map(size).sum::<usize>() <= MEMORY_BUDGET {
        return memories.to_vec();
    }
    let texts: Vec<&str> = memories.iter().map(String::as_str).collect();
    let scores = scores(&texts, query);
    let latest = memories.len().saturating_sub(LATEST_MEMORIES);
    let mut ranked: Vec<usize> = (0..memories.len()).collect();
    // The latest first, then the best matches, the newer of equals first.
    ranked
        .sort_by(|&a, &b| (b >= latest).cmp(&(a >= latest)).then(scores[b].0.total_cmp(&scores[a].0)).then(b.cmp(&a)));
    let (mut spent, mut kept) = (0, Vec::new());
    for index in ranked {
        if spent + size(&memories[index]) <= MEMORY_BUDGET {
            spent += size(&memories[index]);
            kept.push(index);
        }
    }
    kept.sort_unstable();
    kept.into_iter().map(|i| memories[i].clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_words_are_sorted_for_the_search() {
        assert!(COMMON.is_sorted());
    }

    #[test]
    fn a_turn_is_recalled_by_what_it_was_about() {
        let passages: Vec<String> = [
            "Mara: The brass key opens the lighthouse door.\n\nYou: I will keep it safe.",
            "Tobin: Supper is ready.",
            "Mara: My brother drowned the winter the ferry sank.",
            "Tobin: The road north is closed.",
        ]
        .map(str::to_owned)
        .to_vec();
        let found = recalled(&passages, "I take out the brass key and walk to the lighthouse.");
        assert_eq!(found, ["Mara: The brass key opens the lighthouse door.\nYou: I will keep it safe."]);
        // One word in common is chance; nothing in common is nothing.
        assert!(recalled(&passages, "The winter was long.").is_empty());
        assert!(recalled(&passages, "").is_empty() && recalled(&[], "brass key").is_empty());
        // Endings do not hide a word.
        assert_eq!(recalled(&passages, "What about your brothers, and those ferries that drowned?").len(), 1);
    }

    #[test]
    fn long_passages_are_cut_around_the_match() {
        let filler = "Tobin: He talks about the weather for a while, as he does.\n".repeat(40);
        let passage = format!("{filler}Mara: The brass key opens the lighthouse. Remember the lighthouse.\n{filler}");
        let found = recalled(&[passage, "Tobin: Soup.".into()], "brass key, lighthouse");
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with('…') && found[0].contains("brass key"));
        assert!(found[0].chars().count() <= PASSAGE_CHARS + 60);
        // Wide characters are never cut in half.
        let wide = "灯台の鍵は海の底に眠っている。".repeat(200);
        assert_eq!(recalled(&[wide, "別の話".into()], "灯台の鍵").len(), 1);
    }

    #[test]
    fn many_memories_are_narrowed_to_what_matters() {
        let few = vec!["Mara owns the key.".to_owned()];
        assert_eq!(relevant(&few, "anything"), few);
        let mut many: Vec<String> =
            (0..200).map(|i| format!("Fact {i}: the harbour master wrote down another ship.")).collect();
        "Mara promised to light the beacon at midnight.".clone_into(&mut many[3]);
        let kept = relevant(&many, "Mara climbs to the beacon.");
        assert!(kept.len() < many.len());
        assert!(kept.contains(&many[3]) && kept.ends_with(&many[194..]), "the match and the latest are kept");
        assert!(kept.iter().map(|m| m.chars().count()).sum::<usize>() <= MEMORY_BUDGET);
    }
}
