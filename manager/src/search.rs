// Steam client library search & ranking engine ported from Steam's shipped UI bundle
// (steamui/chunk~5ad53110ba.js: qKt boundary scorer, kKt Levenshtein, Jj multi-token
// non-overlapping interval + fuzzy scorer, cKt Hangul Chosung prefix matcher,
// plus sort_as article/trademark normalization and exact Steam AppID matching).

const HANGUL_BASE: u32 = 44032; // '가'
const HANGUL_END: u32 = 55203; // '힣'
const HANGUL_CHOSUNG_STEP: u32 = 588;
const HANGUL_JONG_COUNT: u32 = 28;
const CHOSUNG_BASE: u32 = 12592;
const CHOSUNG_MIN: u32 = 12593;
const CHOSUNG_MAX: u32 = 12622;

const JONG_PREFIX_BASE: [u32; 28] = [
    0, 0, 0, 1, 0, 4, 4, 0, 0, 8, 8, 8, 8, 8, 8, 8, 0, 0, 17, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const JONG_TO_CHO: [i32; 28] = [
    -1, 0, 1, 9, 2, 12, 18, 3, 5, 0, 6, 7, 9, 16, 17, 18, 6, 7, 9, 9, 10, 11, 12, 14, 15, 16, 17,
    18,
];
const CHOSUNG_INDEX: [i32; 32] = [
    -1, 0, 1, -1, 2, -1, -1, 3, 4, 5, -1, -1, -1, -1, -1, -1, -1, 6, 7, 8, -1, 9, 10, 11, 12, 13,
    14, 15, 16, 17, 18, -1,
];

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    let n = b.len();
    if n == 0 {
        return a.len();
    }
    if n <= 64 {
        let mut row = [0usize; 65];
        for (j, slot) in row.iter_mut().take(n + 1).enumerate() {
            *slot = j;
        }
        for (i, &ca) in a.iter().enumerate() {
            let mut prev_diag = row[0];
            row[0] = i + 1;
            for (j, &cb) in b.iter().enumerate() {
                let saved = row[j + 1];
                let cost = usize::from(ca != cb);
                row[j + 1] = (row[j + 1] + 1).min(row[j] + 1).min(prev_diag + cost);
                prev_diag = saved;
            }
        }
        row[n]
    } else {
        let mut row: Vec<usize> = (0..=n).collect();
        for (i, &ca) in a.iter().enumerate() {
            let mut prev_diag = row[0];
            row[0] = i + 1;
            for (j, &cb) in b.iter().enumerate() {
                let saved = row[j + 1];
                let cost = usize::from(ca != cb);
                row[j + 1] = (row[j + 1] + 1).min(row[j] + 1).min(prev_diag + cost);
                prev_diag = saved;
            }
        }
        row[n]
    }
}

/// Steam's `qKt` boundary bonus:
/// - Start of title:       (3 + tok_len / cand_len) / 4
/// - Word/punct/camelCase: (2 + tok_len / cand_len) / 4
/// - Mid-word substring:   (1 + tok_len / cand_len) / 4
fn token_boundary_score(tok_len: usize, cand_lower: &[char], cand_orig: &[char], pos: usize) -> f64 {
    let ratio = tok_len as f64 / cand_lower.len().max(1) as f64;
    if pos == 0 {
        (3.0 + ratio) / 4.0
    } else {
        let prev_l = cand_lower[pos - 1];
        let prev_o = cand_orig[pos - 1];
        let cur_o = cand_orig[pos];
        let is_boundary = prev_l.is_whitespace()
            || !prev_l.is_alphanumeric()
            || (cur_o.is_uppercase() && prev_o.is_lowercase());
        if is_boundary {
            (2.0 + ratio) / 4.0
        } else {
            (1.0 + ratio) / 4.0
        }
    }
}

fn find_slice(hay: &[char], needle: &[char], start: usize, end: usize) -> Option<usize> {
    if needle.is_empty() || end <= start || end - start < needle.len() {
        return None;
    }
    let last = end - needle.len();
    (start..=last).find(|&i| hay[i..i + needle.len()] == *needle)
}

fn word_spans(chars: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && !chars[i].is_alphanumeric() {
            i += 1;
        }
        let s = i;
        while i < chars.len() && chars[i].is_alphanumeric() {
            i += 1;
        }
        if i > s {
            out.push((s, i));
        }
    }
    out
}

fn fuzzy_token_score(dist: usize, tok_len: usize, cand_len: usize, is_longest: bool) -> f64 {
    if tok_len <= 4 || (dist as f64) / (tok_len as f64) >= 0.5 {
        return 0.0;
    }
    let matched = tok_len.saturating_sub(dist) as f64 / cand_len.max(1) as f64;
    if is_longest && dist < 2 {
        (1.0 + matched) / 4.0
    } else {
        matched / 4.0
    }
}

/// Exact port of Steam's `Jj` multi-token non-overlapping interval + fuzzy scorer.
/// `tokens` must be lowercased and sorted longest-first.
fn score_candidate(tokens: &[Vec<char>], cand_orig: &[char], cand_lower: &[char]) -> f64 {
    if cand_lower.is_empty() || tokens.is_empty() {
        return 0.0;
    }
    let mut spans: Vec<(usize, usize)> = vec![(0, cand_lower.len())];
    let mut score = 1.0f64;
    let mut cached_words: Option<Vec<(usize, usize)>> = None;

    for (idx, tok) in tokens.iter().enumerate() {
        let mut best_l = 0.0f64;
        let mut best_match: Option<(usize, usize, usize)> = None; // (pos, len, span_idx)

        // Exact search across remaining unmatched spans
        for (si, &(sb, se)) in spans.iter().enumerate() {
            let mut cursor = sb;
            while let Some(pos) = find_slice(cand_lower, tok, cursor, se) {
                let s = token_boundary_score(tok.len(), cand_lower, cand_orig, pos);
                if s > best_l {
                    best_l = s;
                    best_match = Some((pos, tok.len(), si));
                }
                cursor = pos + 1;
            }
        }

        // Fuzzy fallback (Steam activates when no exact match and token length > 4)
        if best_match.is_none() && tok.len() > 4 {
            let t = tok.len();
            let is_longest = idx == 0;
            for (si, &(sb, se)) in spans.iter().enumerate() {
                if se - sb >= t {
                    for pos in sb..=(se - t) {
                        let dist = levenshtein(tok, &cand_lower[pos..pos + t]);
                        let s = fuzzy_token_score(dist, t, cand_lower.len(), is_longest);
                        if s > 0.1 && s > best_l {
                            best_l = s;
                            best_match = Some((pos, t, si));
                        }
                    }
                }
            }
            // Also test individual words within ±1 length to handle single-letter insertions/deletions
            // (e.g. "uncarted" -> "Uncharted", "uncharrted" -> "Uncharted").
            let words = cached_words.get_or_insert_with(|| word_spans(cand_lower));
            for &(ws, we) in words.iter() {
                let wl = we - ws;
                if wl + 1 < t || wl > t + 1 {
                    continue;
                }
                let Some(si) = spans.iter().position(|&(sb, se)| ws >= sb && we <= se) else {
                    continue;
                };
                let dist = levenshtein(tok, &cand_lower[ws..we]);
                let s = fuzzy_token_score(dist, t, cand_lower.len(), is_longest);
                if s > 0.1 && s > best_l {
                    best_l = s;
                    best_match = Some((ws, wl, si));
                }
            }
        }

        if best_l <= 0.0 {
            return 0.0;
        }
        if idx + 1 < tokens.len() {
            if let Some((pos, mlen, si)) = best_match {
                let end = pos + mlen;
                let (sb, se) = spans[si];
                if pos == sb {
                    if end >= se {
                        spans.remove(si);
                    } else {
                        spans[si] = (end, se);
                    }
                } else if end >= se {
                    spans[si] = (sb, pos);
                } else {
                    spans[si] = (sb, pos);
                    spans.insert(si + 1, (end, se));
                }
            }
        }
        score *= best_l;
        if spans.is_empty() && idx + 1 < tokens.len() {
            return 0.0;
        }
    }
    score
}

fn lowercase_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn chosung_index(code: u32) -> i32 {
    if !(CHOSUNG_MIN..=CHOSUNG_MAX).contains(&code) {
        return -1;
    }
    CHOSUNG_INDEX[(code - CHOSUNG_BASE) as usize]
}

/// Exact port of Steam's `cKt` Korean Hangul Chosung prefix matcher.
fn hangul_chosung_matches(cand_lower: &[char], query_lower: &[char]) -> bool {
    if cand_lower.is_empty() || query_lower.is_empty() {
        return false;
    }
    let Some(&last_ch) = query_lower.last() else {
        return false;
    };
    let last_code = last_ch as u32;
    let cho_idx = chosung_index(last_code);
    if !((HANGUL_BASE..=HANGUL_END).contains(&last_code) || cho_idx >= 0) {
        return false;
    }
    let prefix = &query_lower[..query_lower.len() - 1];
    let jong = last_code.wrapping_sub(HANGUL_BASE) % HANGUL_JONG_COUNT;
    let cho_base = if cho_idx >= 0 {
        HANGUL_BASE + (cho_idx as u32) * HANGUL_CHOSUNG_STEP
    } else {
        0
    };
    let mut off = 0usize;
    while off < cand_lower.len() {
        let rel = if prefix.is_empty() {
            Some(0)
        } else {
            find_slice(cand_lower, prefix, off, cand_lower.len()).map(|p| p - off)
        };
        let Some(rel) = rel else {
            return false;
        };
        let s = &cand_lower[off + rel..];
        if s.len() < prefix.len() + 1 {
            return false;
        }
        let ch = s[prefix.len()] as u32;
        let matched = if cho_idx >= 0 {
            ch >= cho_base && ch < cho_base + HANGUL_CHOSUNG_STEP
        } else if ch >= last_code {
            match jong {
                0 => ch - last_code < HANGUL_JONG_COUNT,
                1 => ch - last_code == 2,
                4 => ch - last_code < 3,
                8 => ch - last_code < 8,
                17 => ch - last_code < 2,
                _ => false,
            }
        } else if s.len() >= prefix.len() + 2
            && ch >= HANGUL_BASE
            && last_code - ch < HANGUL_JONG_COUNT
            && (ch - HANGUL_BASE) % HANGUL_JONG_COUNT == JONG_PREFIX_BASE[jong as usize]
        {
            let next_cho = JONG_TO_CHO[jong as usize];
            if next_cho >= 0 {
                let nbase = HANGUL_BASE + (next_cho as u32) * HANGUL_CHOSUNG_STEP;
                let next_ch = s[prefix.len() + 1] as u32;
                next_ch >= nbase && next_ch < nbase + HANGUL_CHOSUNG_STEP
            } else {
                false
            }
        } else {
            false
        };
        if matched {
            return true;
        }
        off += rel + 1;
    }
    false
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn build_sort_as(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|&c| !matches!(c, '®' | '™' | '©'))
        .collect();
    let collapsed = collapse_spaces(&cleaned);
    let lower = collapsed.to_lowercase();
    for prefix in ["the ", "a ", "an "] {
        if lower.starts_with(prefix) {
            let cut = collapsed.chars().skip(prefix.len()).collect::<String>();
            if !cut.is_empty() {
                return cut;
            }
        }
    }
    collapsed
}

fn strip_punctuation(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '®' | '™' | '©' | '\'' | '\u{2019}' | '.') {
            continue;
        }
        if c.is_alphanumeric() {
            out.push(c);
        } else {
            out.push(' ');
        }
    }
    collapse_spaces(&out)
}

fn build_tokens(query_lower: &str) -> Vec<Vec<char>> {
    let mut toks: Vec<Vec<char>> = query_lower
        .split_whitespace()
        .map(|w| w.chars().collect())
        .collect();
    toks.sort_by_key(|t| std::cmp::Reverse(t.len()));
    toks
}

pub struct PreparedQuery {
    empty: bool,
    exact_id: Option<u32>,
    q_lower_chars: Vec<char>,
    tokens: Vec<Vec<char>>,
    stripped_tokens: Option<Vec<Vec<char>>>,
}

impl PreparedQuery {
    pub fn new(query: &str) -> Self {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Self {
                empty: true,
                exact_id: None,
                q_lower_chars: Vec::new(),
                tokens: Vec::new(),
                stripped_tokens: None,
            };
        }
        let exact_id = trimmed.parse::<u32>().ok();
        let q_lower: String = trimmed.chars().map(lowercase_char).collect();
        let q_lower_chars: Vec<char> = q_lower.chars().collect();
        let tokens = build_tokens(&q_lower);
        let q_stripped = strip_punctuation(&q_lower);
        let stripped_tokens = (q_stripped != q_lower && !q_stripped.is_empty())
            .then(|| build_tokens(&q_stripped));
        Self {
            empty: false,
            exact_id,
            q_lower_chars,
            tokens,
            stripped_tokens,
        }
    }

    pub fn score_game(&self, name: &str, steam_app_id: Option<u32>) -> f64 {
        if self.empty {
            return 0.75;
        }
        if let (Some(q_id), Some(id)) = (self.exact_id, steam_app_id) {
            if q_id == id {
                return 1.0;
            }
        }

        let sort_as = build_sort_as(name);
        let stripped = strip_punctuation(name);

        let mut candidates: Vec<&str> = Vec::with_capacity(3);
        candidates.push(name);
        if sort_as != name && !sort_as.is_empty() {
            candidates.push(&sort_as);
        }
        if stripped != name && stripped != sort_as && !stripped.is_empty() {
            candidates.push(&stripped);
        }

        let mut best = 0.0f64;
        let mut name_lower_chars: Option<Vec<char>> = None;
        for (ci, &cand) in candidates.iter().enumerate() {
            let orig: Vec<char> = cand.chars().collect();
            let lower: Vec<char> = orig.iter().map(|&c| lowercase_char(c)).collect();
            best = best.max(score_candidate(&self.tokens, &orig, &lower));
            if let Some(ref stoks) = self.stripped_tokens {
                best = best.max(score_candidate(stoks, &orig, &lower));
            }
            if ci == 0 {
                name_lower_chars = Some(lower);
            }
        }
        if best > 0.0 {
            return best;
        }

        if let Some(ref nl) = name_lower_chars {
            if hangul_chosung_matches(nl, &self.q_lower_chars) {
                return 1.0;
            }
        }
        0.0
    }
}

/// Scores a game against `query` using Steam's library search algorithm.
/// Returns `0.75` for empty queries, `0.0` for non-matches, and higher scores
/// for stronger matches (up to `1.0`).
#[cfg(test)]
pub fn score_game(name: &str, steam_app_id: Option<u32>, query: &str) -> f64 {
    PreparedQuery::new(query).score_game(name, steam_app_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_and_exact_appid() {
        assert_eq!(score_game("Control", None, "   "), 0.75);
        assert_eq!(score_game("The Witcher 3", Some(292030), "292030"), 1.0);
        assert_eq!(score_game("The Witcher 3", Some(292030), "999999"), 0.0);
    }

    #[test]
    fn boundary_ranking_matches_steam() {
        let prefix = score_game("Control Resonant", None, "con");
        let word = score_game("Remote Control", None, "con");
        let mid = score_game("Recon Squad", None, "con");
        assert!(prefix > word, "prefix={prefix} word={word}");
        assert!(word > mid, "word={word} mid={mid}");
        assert!(mid > 0.0);
    }

    #[test]
    fn multi_word_out_of_order_and_non_overlapping() {
        assert!(score_game("LEGO Batman: Legacy of the Dark Knight", None, "batman dark") > 0.0);
        assert!(score_game("Mirror's Edge Catalyst", None, "edge mirror") > 0.0);
        // "red" must NOT match the same span twice
        assert_eq!(score_game("Red Dead", None, "red red"), 0.0);
        assert!(score_game("Red Dead Redemption", None, "red red") > 0.0);
        assert!(score_game("Red Alert Red", None, "red red") > 0.0);
        // Longest token consumed first
        assert!(score_game("Red Dead Redemption", None, "redemption red") > 0.0);
    }

    #[test]
    fn fuzzy_typos_and_rejections() {
        // Substitution typo in long token
        assert!(score_game("Mirror's Edge Catalyst", None, "catalist") > 0.0);
        // Missing / extra single letter in word
        assert!(score_game("Uncharted Legacy of Thieves Collection", None, "uncarted") > 0.0);
        assert!(score_game("Uncharted Legacy of Thieves Collection", None, "uncharrted") > 0.0);
        // Short tokens (<= 4 chars) must NOT fuzzy-match
        assert_eq!(score_game("God of War", None, "car"), 0.0);
        // Excessive edit distance (>= 50%) rejected
        assert_eq!(score_game("Catalyst", None, "zzzzzz"), 0.0);
    }

    #[test]
    fn sort_as_and_punctuation_stripping() {
        let s_the = score_game("The Last of Us Part II Remastered", None, "last of us");
        let s_direct = score_game("Last of Us Part II Remastered", None, "last of us");
        assert!((s_the - s_direct).abs() < 1e-6, "s_the={s_the} s_direct={s_direct}");
        assert!(score_game("Mirror's Edge Catalyst", None, "mirrors edge") > 0.0);
        assert!(score_game("Mirror's Edge Catalyst", None, "mirror's edge") > 0.0);
        assert!(score_game("LEGO® Batman™: Legacy", None, "lego batman") > 0.0);
        assert!(score_game("P.T. PC Port", None, "pt") > 0.0);
    }

    #[test]
    fn hangul_chosung_matches_like_steam() {
        assert_eq!(score_game("배틀그라운드", None, "ㅂ"), 1.0);
        assert_eq!(score_game("배틀그라운드", None, "배ㅌ"), 1.0);
        assert!(score_game("배틀그라운드", None, "배틀") > 0.8);
    }

    #[test]
    fn edge_cases_unicode_hangul_and_exhausted_spans() {
        assert!(score_game("İstanbul İndie", None, "indie") > 0.0);
        assert!(score_game("İstanbul İndie", None, "istanbul") > 0.0);
        assert!(score_game("İstanbul İndie", None, "İstanbul") > 0.0);
        assert_eq!(score_game("\u{ABEA}x", None, "가"), 0.0);
        assert_eq!(score_game("Control", None, "control zzzzzz"), 0.0);
        assert_eq!(score_game("Control", None, "control control"), 0.0);
    }

    #[test]
    fn quantized_score_sorting_is_strict_total_order() {
        let mut items = [
            (0usize, false, "Bravo", 0.500_000_4f64),
            (1usize, true, "Charlie", 0.500_000_1f64),
            (2usize, false, "Alpha", 0.500_000_3f64),
            (3usize, false, "Delta", 0.500_001_6f64),
            (4usize, true, "Echo", 0.499_999_8f64),
        ];
        let key = |&(i, inst, name, s): &(usize, bool, &str, f64)| {
            (std::cmp::Reverse((s * 1_000_000.0).round() as i64), !inst, name.to_lowercase(), i)
        };
        items.sort_by_key(key);
        let ids: Vec<usize> = items.iter().map(|x| x.0).collect();
        assert_eq!(ids, vec![3, 1, 4, 2, 0]);
        for pair in items.windows(2) {
            assert!(key(&pair[0]) <= key(&pair[1]));
        }
    }

    #[test]
    fn prepared_query_matches_score_game() {
        let cases = [
            ("", "Control", None),
            ("292030", "The Witcher 3", Some(292030)),
            ("con", "Control Resonant", None),
            ("edge mirror", "Mirror's Edge Catalyst", None),
            ("uncarted", "Uncharted Legacy of Thieves Collection", None),
            ("ㅂ", "배틀그라운드", None),
        ];
        for (q, name, id) in cases {
            let pq = PreparedQuery::new(q);
            assert_eq!(pq.score_game(name, id), score_game(name, id, q));
        }
    }
}
