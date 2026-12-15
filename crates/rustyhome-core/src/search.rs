//! Incremental on-device app search.
//!
//! Everything is local: the index is built from enumerated labels and
//! never leaves the device. Entries are pre-normalized once (case and
//! diacritics folded) so a keystroke is a linear scan over a few
//! hundred short strings — no allocation in the hot path beyond the
//! result list, which keeps search typing inside the frame budget
//! (RESEARCH.md §6).
//!
//! Ranking, best first: exact label, label prefix, word prefix,
//! initials, substring, alias matches, package substring, subsequence
//! (fuzzy). Multi-token queries require every token to match.

use crate::model::{AppEntry, AppId, DrawerSort};

/// Fold case and Latin diacritics, drop combining marks, collapse
/// punctuation to spaces. Polish letters are first-class (ą ć ę ł ń ó
/// ś ź ż), as are common Western/Central European ones.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        fold_char(ch, &mut out);
    }
    // Collapse runs of spaces and trim.
    let mut collapsed = String::with_capacity(out.len());
    let mut last_space = true;
    for ch in out.chars() {
        if ch == ' ' {
            if !last_space {
                collapsed.push(' ');
            }
            last_space = true;
        } else {
            collapsed.push(ch);
            last_space = false;
        }
    }
    if collapsed.ends_with(' ') {
        collapsed.pop();
    }
    collapsed
}

fn fold_char(ch: char, out: &mut String) {
    // Combining diacritical marks (U+0300..U+036F) are dropped; the
    // base letter was already emitted.
    if ('\u{0300}'..='\u{036f}').contains(&ch) {
        return;
    }
    for lower in ch.to_lowercase() {
        match lower {
            'a'..='z' | '0'..='9' => out.push(lower),
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ȁ' | 'ȃ' | 'ạ' | 'ả'
            | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' => {
                out.push('a')
            }
            'æ' => out.push_str("ae"),
            'ß' => out.push_str("ss"),
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
            'ď' | 'đ' | 'ð' => out.push('d'),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ẹ' | 'ẻ' | 'ẽ'
            | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => out.push('e'),
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => out.push('g'),
            'ĥ' | 'ħ' => out.push('h'),
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ị' | 'ỉ' => {
                out.push('i')
            }
            'ĵ' => out.push('j'),
            'ķ' => out.push('k'),
            'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => out.push('l'),
            'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ǒ' | 'ȍ' | 'ȏ' | 'ọ' | 'ỏ'
            | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ớ' | 'ờ' | 'ở' | 'ỡ' | 'ợ' => {
                out.push('o')
            }
            'œ' => out.push_str("oe"),
            'ŕ' | 'ŗ' | 'ř' | 'ȑ' | 'ȓ' => out.push('r'),
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => out.push('s'),
            'ţ' | 'ť' | 'ŧ' | 'ț' => out.push('t'),
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ụ' | 'ủ' | 'ứ' | 'ừ'
            | 'ử' | 'ữ' | 'ự' => out.push('u'),
            'ý' | 'ÿ' | 'ŷ' => out.push('y'),
            'þ' => out.push_str("th"),
            'ź' | 'ż' | 'ž' => out.push('z'),
            _ => {
                if lower.is_alphanumeric() {
                    // Non-Latin scripts (Cyrillic, Greek, CJK, ...) are
                    // kept as-is; substring/prefix still work.
                    out.push(lower);
                } else {
                    out.push(' ');
                }
            }
        }
    }
}

struct IndexedEntry {
    app: AppId,
    label_norm: String,
    words: Vec<String>,
    initials: String,
    package_norm: String,
    aliases_norm: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub app: AppId,
    pub score: i32,
}

pub struct SearchIndex {
    entries: Vec<IndexedEntry>,
    /// Indices in drawer (alphabetical) order, for empty queries.
    drawer_order: Vec<usize>,
}

impl SearchIndex {
    pub fn build(entries: &[AppEntry], sort: DrawerSort) -> SearchIndex {
        let mut indexed: Vec<IndexedEntry> = entries
            .iter()
            .map(|e| {
                let label_norm = normalize(&e.label);
                let words: Vec<String> = label_norm
                    .split(' ')
                    .filter(|w| !w.is_empty())
                    .map(str::to_string)
                    .collect();
                let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
                IndexedEntry {
                    app: e.app.clone(),
                    label_norm,
                    words,
                    initials,
                    package_norm: normalize(&e.app.package.replace('.', " ")),
                    aliases_norm: e.aliases.iter().map(|a| normalize(a)).collect(),
                }
            })
            .collect();
        // Entries are stored in drawer order so scans are
        // cache-friendly and empty-query results are a plain map.
        indexed.sort_by(|ea, eb| {
            let profile_key = |e: &IndexedEntry| match sort {
                DrawerSort::Alphabetical => 0,
                DrawerSort::ProfileThenAlphabetical => e.app.profile.0,
            };
            profile_key(ea)
                .cmp(&profile_key(eb))
                .then_with(|| ea.label_norm.cmp(&eb.label_norm))
                .then_with(|| ea.app.cmp(&eb.app))
        });
        SearchIndex {
            drawer_order: (0..indexed.len()).collect(),
            entries: indexed,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drawer order (empty search box).
    pub fn drawer(&self) -> Vec<AppId> {
        self.drawer_order
            .iter()
            .map(|&i| self.entries[i].app.clone())
            .collect()
    }

    /// Ranked hits for `query`. Empty/whitespace query = drawer order
    /// with score 0. `limit` caps the result list (0 = no cap).
    pub fn query(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.query_candidates(query, None, limit)
    }

    fn query_candidates(
        &self,
        query: &str,
        candidates: Option<&[usize]>,
        limit: usize,
    ) -> Vec<SearchHit> {
        let normalized = normalize(query);
        let tokens: Vec<&str> = normalized.split(' ').filter(|t| !t.is_empty()).collect();
        if tokens.is_empty() {
            let mut hits: Vec<SearchHit> = self
                .drawer()
                .into_iter()
                .map(|app| SearchHit { app, score: 0 })
                .collect();
            if limit > 0 {
                hits.truncate(limit);
            }
            return hits;
        }
        let mut hits: Vec<(i32, usize)> = Vec::new();
        let scan = |idx: usize, hits: &mut Vec<(i32, usize)>| {
            if let Some(score) = score_entry(&self.entries[idx], &tokens) {
                hits.push((score, idx));
            }
        };
        match candidates {
            Some(list) => {
                for &idx in list {
                    scan(idx, &mut hits);
                }
            }
            None => {
                for idx in 0..self.entries.len() {
                    scan(idx, &mut hits);
                }
            }
        }
        // Score desc, then drawer order (entries are stored in drawer
        // order, so index asc is the alphabetical tie-break).
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        if limit > 0 {
            hits.truncate(limit);
        }
        hits.into_iter()
            .map(|(score, idx)| SearchHit {
                app: self.entries[idx].app.clone(),
                score,
            })
            .collect()
    }
}

/// A typing session: when the query only grows, re-scan just the
/// previous candidates. Extending a query can only shrink the match
/// set for every scoring rule here (prefix/substring/subsequence/
/// initials), so narrowing is exact, not approximate. Any other edit
/// (backspace, paste, clear) falls back to a full scan.
pub struct SearchSession<'a> {
    index: &'a SearchIndex,
    last_query: String,
    last_candidates: Option<Vec<usize>>,
}

impl<'a> SearchSession<'a> {
    pub fn new(index: &'a SearchIndex) -> SearchSession<'a> {
        SearchSession {
            index,
            last_query: String::new(),
            last_candidates: None,
        }
    }

    pub fn query(&mut self, query: &str, limit: usize) -> Vec<SearchHit> {
        let normalized = normalize(query);
        let can_narrow = !self.last_query.is_empty()
            && normalized.len() > self.last_query.len()
            && normalized.starts_with(&self.last_query)
            && self.last_candidates.is_some();
        let hits = if can_narrow {
            self.index
                .query_candidates(query, self.last_candidates.as_deref(), 0)
        } else {
            self.index.query(query, 0)
        };
        // Remember the full (untruncated) candidate set for narrowing.
        self.last_candidates = Some(
            hits.iter()
                .filter_map(|hit| self.index.entries.iter().position(|e| e.app == hit.app))
                .collect(),
        );
        self.last_query = normalized;
        let mut hits = hits;
        if limit > 0 {
            hits.truncate(limit);
        }
        hits
    }
}

fn score_entry(entry: &IndexedEntry, tokens: &[&str]) -> Option<i32> {
    let mut total = 0i32;
    for token in tokens {
        total += score_token(entry, token)?;
    }
    // Whole-query bonuses for single-token exact/prefix label matches
    // are already in score_token; multi-token gets a small bonus when
    // tokens appear in label order.
    if tokens.len() > 1 {
        let mut pos = 0usize;
        let mut in_order = true;
        for token in tokens {
            match entry.label_norm[pos..].find(token) {
                Some(found) => pos += found + token.len(),
                None => {
                    in_order = false;
                    break;
                }
            }
        }
        if in_order {
            total += 50;
        }
    }
    Some(total)
}

fn score_token(entry: &IndexedEntry, token: &str) -> Option<i32> {
    let label = &entry.label_norm;
    if label == token {
        return Some(1000);
    }
    if let Some(rest) = label.strip_prefix(token) {
        // Shorter remainder = closer match.
        return Some(800 - rest.chars().count().min(99) as i32);
    }
    if entry.words.iter().any(|w| w.starts_with(token)) {
        return Some(700);
    }
    if token.chars().count() >= 2 && entry.initials.starts_with(token) {
        return Some(650);
    }
    if let Some(pos) = label.find(token) {
        return Some(500 - pos.min(99) as i32);
    }
    for alias in &entry.aliases_norm {
        if alias == token {
            return Some(600);
        }
        if alias.starts_with(token) {
            return Some(550);
        }
        if alias.contains(token) {
            return Some(450);
        }
    }
    if entry.package_norm.contains(token) {
        return Some(300);
    }
    subsequence_score(label, token)
}

/// Fuzzy subsequence: all query chars in order. Score falls with gaps.
fn subsequence_score(haystack: &str, needle: &str) -> Option<i32> {
    let mut hay = haystack.chars();
    let mut gaps = 0i32;
    let mut first = true;
    for want in needle.chars() {
        loop {
            match hay.next() {
                Some(c) if c == want => break,
                Some(_) => {
                    if !first {
                        gaps += 1;
                    }
                }
                None => return None,
            }
        }
        first = false;
    }
    Some(200 - gaps.min(150))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProfileId;

    fn entry(pkg: &str, label: &str) -> AppEntry {
        AppEntry::new(
            AppId::new(pkg, format!("{pkg}.Main"), ProfileId::PERSONAL).unwrap(),
            label,
        )
    }

    fn index() -> SearchIndex {
        let entries = vec![
            entry("com.google.android.gm", "Gmail"),
            entry("com.google.android.apps.maps", "Google Maps"),
            entry("pl.mbank", "mBank"),
            entry("com.example.zrodlo", "Źródło Życia"),
            entry("org.mozilla.firefox", "Firefox"),
            entry("com.spotify.music", "Spotify"),
            entry("de.db.app", "DB Navigator"),
            entry("com.example.galeria", "Galeria"),
        ];
        SearchIndex::build(&entries, DrawerSort::Alphabetical)
    }

    fn labels(hits: &[SearchHit]) -> Vec<String> {
        hits.iter().map(|h| h.app.package.clone()).collect()
    }

    #[test]
    fn normalize_folds_polish_and_punctuation() {
        assert_eq!(normalize("Źródło Życia"), "zrodlo zycia");
        assert_eq!(normalize("  Gęślą-Jaźń! "), "gesla jazn");
        assert_eq!(normalize("Straße"), "strasse");
        assert_eq!(normalize("Café"), "cafe");
        assert_eq!(normalize("e\u{301}clair"), "eclair");
    }

    #[test]
    fn prefix_beats_substring_beats_fuzzy() {
        let idx = index();
        let hits = idx.query("g", 0);
        // Label-prefix matches first, shortest remainder wins:
        // gmail (rest 4) < galeria (6) < google maps (10).
        assert_eq!(hits[0].app.package, "com.google.android.gm");
        assert_eq!(hits[1].app.package, "com.example.galeria");
    }

    #[test]
    fn ranking_and_diacritics() {
        let idx = index();
        assert_eq!(labels(&idx.query("gmail", 0))[0], "com.google.android.gm");
        assert_eq!(labels(&idx.query("zrodlo", 0))[0], "com.example.zrodlo");
        assert_eq!(labels(&idx.query("źród", 0))[0], "com.example.zrodlo");
        assert_eq!(labels(&idx.query("gm", 0))[0], "com.google.android.gm");
        // word prefix
        assert_eq!(
            labels(&idx.query("maps", 0))[0],
            "com.google.android.apps.maps"
        );
        // initials
        assert_eq!(labels(&idx.query("dbn", 0))[0], "de.db.app");
        // fuzzy subsequence
        assert!(labels(&idx.query("sptfy", 0)).contains(&"com.spotify.music".to_string()));
        // package substring
        assert!(labels(&idx.query("mozilla", 0)).contains(&"org.mozilla.firefox".to_string()));
        // no match
        assert!(idx.query("qqqq", 0).is_empty());
    }

    #[test]
    fn multi_token_requires_all() {
        let idx = index();
        let hits = idx.query("google maps", 0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].app.package, "com.google.android.apps.maps");
        assert!(idx.query("google firefox", 0).is_empty());
    }

    #[test]
    fn empty_query_is_drawer_order() {
        let idx = index();
        let hits = idx.query("  ", 0);
        assert_eq!(hits.len(), 8);
        assert_eq!(hits[0].app.package, "de.db.app"); // "db navigator" first
        assert_eq!(idx.query("", 3).len(), 3);
    }

    #[test]
    fn session_narrowing_matches_full_scan() {
        let idx = index();
        let mut session = SearchSession::new(&idx);
        for q in ["g", "gm", "gma", "gmai", "gmail", "gma", "go", "goo", ""] {
            assert_eq!(session.query(q, 0), idx.query(q, 0), "query {q:?}");
        }
    }

    #[test]
    fn profile_then_alphabetical_order() {
        let work = AppEntry::new(
            AppId::new("a.a", "a.a.Main", ProfileId(10)).unwrap(),
            "Aardvark",
        );
        let personal = entry("z.z", "Zebra");
        let idx = SearchIndex::build(&[work, personal], DrawerSort::ProfileThenAlphabetical);
        let drawer = idx.drawer();
        assert_eq!(drawer[0].package, "z.z");
        assert_eq!(drawer[1].package, "a.a");
    }
}
