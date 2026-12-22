//! Fuzzy matching for the list pickers: ranks a row against what has been typed.

/// Only this much of a text is looked at, so an 8 KB URL costs no more than a title.
const MAX_TEXT: usize = 256;
/// Only this much of a query word is matched; the rest of a longer word is ignored.
const MAX_WORD: usize = 64;

const MATCH: i64 = 16;
const CONSECUTIVE: i64 = 12;
const START: i64 = 10;
const BOUNDARY: i64 = 8;
const GAP_OPEN: i64 = 3;
const GAP_EXTEND: i64 = 1;
/// The penalty for a late first match stops growing here, so where a word sits
/// in a long text never outweighs how well it matches.
const MAX_LATE: i64 = 4;
/// Scores are scaled by this before the text length is subtracted, which keeps
/// the length a tie-break only; it must exceed the combined row length.
const TIE: i64 = 1024;

/// How well `query` matches a row, higher is better; None when it doesn't match.
///
/// Every whitespace-separated word of the query must be a case-insensitive
/// subsequence of the text, and the score is the sum of the best alignment of
/// each. Only the first 256 chars of each field and the first 64 of each word are
/// considered, so a word found only further into the text does not match.
/// Scores are only meaningful against each other for the same query, and a
/// match with long gaps can score below zero.
pub fn score_row(query: &str, title: &str, detail: &str) -> Option<i64> {
    if query.trim().is_empty() {
        return Some(0);
    }
    let mut chars: Vec<_> = title.chars().take(MAX_TEXT).collect();
    if !detail.is_empty() {
        chars.push(' ');
        chars.extend(detail.chars().take(MAX_TEXT));
    }
    let folded: Vec<char> = chars.iter().map(|&c| fold(c)).collect();
    let bonus: Vec<i64> = (0..chars.len()).map(|at| bonus(&chars, at)).collect();
    let mut total = 0;
    for word in query.split_whitespace() {
        total += word_score(word, &folded, &bonus)?;
    }
    Some(total * TIE - chars.len() as i64)
}

/// One char in, one char out, so positions in the folded text stay those of the
/// original; full lowercasing can turn one char into several.
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn bonus(chars: &[char], at: usize) -> i64 {
    let Some(&before) = at.checked_sub(1).and_then(|i| chars.get(i)) else {
        return START;
    };
    let camel = before.is_lowercase() && chars[at].is_uppercase();
    if camel || matches!(before, ' ' | '/' | '.' | '-' | '_' | ':') {
        BOUNDARY
    } else {
        0
    }
}

/// The best alignment of one word, not the leftmost: `best[j]` is the top score
/// with the word so far ending at text position j, built up a word char at a time.
fn word_score(word: &str, text: &[char], bonus: &[i64]) -> Option<i64> {
    let word: Vec<char> = word.chars().take(MAX_WORD).map(fold).collect();
    // Most rows don't match at all; this rejects them without the quadratic pass.
    let mut rest = text.iter();
    if !word.iter().all(|w| rest.any(|c| c == w)) {
        return None;
    }
    let mut best: Vec<Option<i64>> = text
        .iter()
        .zip(bonus)
        .enumerate()
        .map(|(j, (&c, bonus))| (c == word[0]).then(|| MATCH + bonus - (j as i64).min(MAX_LATE)))
        .collect();
    let mut next = vec![None; text.len()];
    for &w in &word[1..] {
        // The best way to reach j across a gap, and the best straight after j - 1.
        let mut gapped: Option<i64> = None;
        let mut adjacent: Option<i64> = None;
        for (j, (&c, bonus)) in text.iter().zip(bonus).enumerate() {
            let reach = adjacent.map(|s| s + CONSECUTIVE).max(gapped);
            next[j] = reach.filter(|_| c == w).map(|s| s + MATCH + bonus);
            gapped = gapped
                .map(|s| s - GAP_EXTEND)
                .max(adjacent.map(|s| s - GAP_OPEN - GAP_EXTEND));
            adjacent = best[j];
        }
        std::mem::swap(&mut best, &mut next);
    }
    best.into_iter().flatten().max()
}

#[cfg(test)]
mod tests {
    fn score(query: &str, text: &str) -> Option<i64> {
        super::score_row(query, text, "")
    }

    #[test]
    fn text_without_the_query_does_not_match() {
        assert_eq!(score("xyz", "GitHub"), None);
        assert_eq!(score("bug", "gub"), None);
        assert_eq!(score("aa", "a"), None);
        assert_eq!(score("a", ""), None);
    }

    #[test]
    fn empty_query_matches_everything_equally() {
        assert_eq!(score("", "GitHub"), Some(0));
        assert_eq!(score("  \t ", "GitHub"), Some(0));
        assert_eq!(score("", ""), Some(0));
    }

    #[test]
    fn case_is_ignored() {
        assert!(score("GITHUB", "github").is_some());
        assert_eq!(score("git", "GitHub"), score("GIT", "GitHub"));
        assert!(score("čćž", "ČĆŽ").is_some());
    }

    #[test]
    fn every_word_must_match() {
        assert!(score("rust docs", "docs.rs: Rust documentation").is_some());
        assert_eq!(score("rust zzz", "docs.rs: Rust documentation"), None);
        // Each score has the text length taken off once.
        let length = "GitHub".len() as i64;
        assert_eq!(
            score("git hub", "GitHub"),
            Some(score("git", "GitHub").unwrap() + score("hub", "GitHub").unwrap() + length)
        );
    }

    #[test]
    fn better_placed_matches_rank_higher() {
        let prefix = score("tab", "tabxfoo").unwrap();
        let boundary = score("tab", "foo tab").unwrap();
        let mid_word = score("tab", "footabx").unwrap();
        let scattered = score("tab", "xtxaxbx").unwrap();
        assert!(prefix > boundary);
        assert!(boundary > mid_word);
        assert!(mid_word > scattered);
    }

    #[test]
    fn word_starts_beat_a_run_inside_a_word() {
        assert!(score("gh", "GitHub") > score("gh", "something high"));
    }

    #[test]
    fn a_run_beats_scattered_chars_even_from_the_start() {
        assert!(score("go", "The Django docs") > score("go", "Gizmodo"));
    }

    #[test]
    fn alignment_is_not_the_leftmost() {
        assert!(score("abc", "axbxcabc") > score("abc", "axbxcxxx"));
    }

    #[test]
    fn shorter_text_wins_a_tie() {
        assert!(score("quill", "quill") > score("quill", "quill browser"));
    }

    #[test]
    fn length_does_not_outweigh_placement() {
        let long = format!("tab{}", "x".repeat(200));
        assert!(score("tab", &long) > score("tab", "footab"));
    }

    #[test]
    fn non_ascii_text_is_safe() {
        assert!(score("zagreb", "Žuti tramvaj — Zagreb 🚋").is_some());
        assert!(score("日本", "日本語のページ").is_some());
        assert_eq!(score("é", "日本語のページ"), None);
        assert!(score("i", "İstanbul ǅ ß").is_some());
    }

    #[test]
    fn long_title_does_not_hide_the_url() {
        let title = format!("Work · {}", "長".repeat(300));
        assert!(super::score_row("work example", &title, "https://example.org").is_some());
    }

    #[test]
    fn long_text_and_long_words_are_capped() {
        let url = format!("https://example.com/{}?q=needle", "é/".repeat(8000));
        assert!(score("example", &url).is_some());
        assert_eq!(score("needle", &url), None);
        let word = "a".repeat(100);
        assert!(score(&word, &"a".repeat(64)).is_some());
        assert_eq!(score(&word, &"a".repeat(63)), None);
    }
}
