//! Name search keys. Construct them when refreshing the app index, not when painting results.
use pinyin::ToPinyinMulti;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub enum ShuangpinScheme {
    Off,
    #[default]
    Xiaohe,
    Microsoft,
    Ziranma,
}

impl ShuangpinScheme {
    fn mode(self) -> Option<Mode> {
        match self {
            Self::Off => None,
            Self::Xiaohe => Some(Mode::Xiaohe),
            Self::Microsoft => Some(Mode::Microsoft),
            Self::Ziranma => Some(Mode::Ziranma),
        }
    }
}

const MAX_SPELLING_QUERY: usize = 96;

pub struct SearchQuery {
    literal: String,
    compact: String,
    spelling: String,
    microsoft_spelling: Option<String>,
}

impl SearchQuery {
    pub fn new(input: &str) -> Self {
        let literal = input.trim().to_lowercase();
        let compact = compact_alphanumerics(&literal);
        let phonetic = normalize_umlaut(&literal);
        let spelling = compact_alphanumerics(&phonetic);
        // The Microsoft scheme uses ';' as the key for -ing.
        let microsoft_spelling = phonetic.contains(';').then(|| {
            phonetic
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == ';')
                .collect()
        });
        Self {
            literal,
            compact,
            spelling,
            microsoft_spelling,
        }
    }
}

pub struct SearchKey {
    literal: String,
    compact: String,
    acronym: String,
    short_name: String,
    spelling: Option<Spelling>,
}

impl SearchKey {
    pub fn new(name: &str) -> Self {
        let literal = name.to_lowercase();
        let compact = compact_alphanumerics(&literal);
        let (acronym, short_name) = english_aliases(name);
        Self {
            literal,
            compact,
            acronym,
            short_name,
            spelling: Spelling::new(name),
        }
    }

    // Convenience method for single-candidate uses; reuse SearchQuery for full scans.
    #[cfg(test)]
    pub fn rank(&self, query: &str) -> i32 {
        self.rank_query(&SearchQuery::new(query))
    }

    #[cfg(test)]
    pub fn rank_query(&self, query: &SearchQuery) -> i32 {
        self.rank_query_with(query, ShuangpinScheme::default())
    }

    pub fn rank_query_with(&self, query: &SearchQuery, scheme: ShuangpinScheme) -> i32 {
        let mut rank = match_rank(&self.literal, &query.literal, [100, 80, 50]);
        if rank >= 80 || query.compact.is_empty() {
            return rank;
        }
        rank = rank
            .max(match_rank(&self.compact, &query.compact, [97, 76, 48]))
            .max(match_rank(&self.acronym, &query.compact, [89, 63, -1]))
            .max(match_rank(&self.short_name, &query.compact, [89, 62, -1]));
        if let Some(spelling) = &self.spelling {
            if rank < 80 {
                for mode in [Some(Mode::Full), Some(Mode::Initials), scheme.mode()]
                    .into_iter()
                    .flatten()
                {
                    let input = if mode == Mode::Microsoft {
                        query
                            .microsoft_spelling
                            .as_deref()
                            .unwrap_or(&query.spelling)
                    } else if query.microsoft_spelling.is_some()
                        && matches!(mode, Mode::Xiaohe | Mode::Ziranma)
                    {
                        continue;
                    } else {
                        &query.spelling
                    };
                    if !input.is_empty() && input.len() <= MAX_SPELLING_QUERY && input.is_ascii() {
                        rank = rank.max(spelling.rank(mode, input));
                    }
                }
            }
        }
        rank
    }
}

fn match_rank(label: &str, query: &str, [exact, prefix, contains]: [i32; 3]) -> i32 {
    if label == query {
        exact
    } else if label.starts_with(query) {
        prefix
    } else if contains >= 0 && label.contains(query) {
        contains
    } else {
        -1
    }
}

fn compact_alphanumerics(input: &str) -> String {
    input.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn normalize_umlaut(input: &str) -> String {
    input.replace("u:", "v").replace('ü', "v")
}

// Split both spaces and customary Pascal/camel-case bounds, without splitting an
// uppercase run such as OBS. This need not recognize every marketing abbreviation.
fn english_words(name: &str) -> Vec<&str> {
    let raw = name.as_bytes();
    let mut words = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        if !raw[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < raw.len() && raw[i].is_ascii_alphanumeric() {
            let upper = raw[i].is_ascii_uppercase();
            if upper
                && (raw[i - 1].is_ascii_lowercase()
                    || (raw[i - 1].is_ascii_uppercase()
                        && raw.get(i + 1).is_some_and(u8::is_ascii_lowercase)))
            {
                break;
            }
            i += 1;
        }
        words.push(&name[start..i]);
    }
    words
}

fn english_aliases(name: &str) -> (String, String) {
    let words = english_words(name);
    if words.len() < 2 {
        return (String::new(), String::new());
    }
    let acronym = words
        .iter()
        .map(|word| word.as_bytes()[0].to_ascii_lowercase() as char)
        .collect::<String>();
    let last = words
        .last()
        .expect("at least two words")
        .to_ascii_lowercase();
    let short = format!("{}{last}", &acronym[..acronym.len() - 1]);
    (acronym, short)
}

// Only use the single-line GDI advances for bounded, left-to-right labels.
pub(crate) fn title_markable(title: &str) -> bool {
    title.len() <= 768
        && !title.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{0590}'..='\u{08ff}' | '\u{200e}'..='\u{200f}' |
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fb1d}'..='\u{fefc}' |
            '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1eeff}')
        })
}

// Decoration only. Work on the visible title, independently of eligibility.
pub(crate) fn title_hits(title: &str, input: &str) -> Vec<std::ops::Range<usize>> {
    let input = input.trim();
    if input.is_empty() || input.len() > 192 || !title_markable(title) {
        return Vec::new();
    }
    let mut scalars = Vec::new();
    let mut offset = 0;
    for c in title.chars() {
        let end = offset + c.len_utf16();
        scalars.extend(c.to_lowercase().map(|ch| (ch, offset, end)));
        offset = end;
    }
    let needle: Vec<_> = input.chars().flat_map(char::to_lowercase).collect();
    if let Some(i) = scalars
        .windows(needle.len())
        .position(|w| w.iter().map(|&(ch, _, _)| ch).eq(needle.iter().copied()))
    {
        return vec![scalars[i].1..scalars[i + needle.len() - 1].2];
    }
    if !input.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Vec::new();
    }
    let compact: Vec<_> = scalars
        .iter()
        .copied()
        .filter(|&(ch, _, _)| ch.is_alphanumeric())
        .collect();
    if let Some(found) = compact
        .windows(needle.len())
        .find(|w| w.iter().map(|&(ch, _, _)| ch).eq(needle.iter().copied()))
    {
        let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
        for &(_, start, end) in found {
            if let Some(last) = runs.last_mut().filter(|last| last.end >= start) {
                last.end = end;
            } else {
                runs.push(start..end);
            }
        }
        return runs;
    }
    let words = english_words(title);
    if words.len() < 2
        || !words
            .iter()
            .map(|word| word.as_bytes()[0].to_ascii_lowercase() as char)
            .take(needle.len())
            .eq(needle.iter().copied())
    {
        return Vec::new();
    }
    words
        .into_iter()
        .take(needle.len())
        .map(|word| {
            let at = word.as_ptr() as usize - title.as_ptr() as usize;
            let start = title[..at].encode_utf16().count();
            start..start + 1
        })
        .collect()
}

#[test]
fn title_hit_offsets_cover_only_visible_evidence() {
    assert_eq!(
        title_hits("Visual Studio Code", "VSC"),
        [0..1, 7..8, 14..15]
    );
    assert_eq!(title_hits("用 VS Code 打开", "vsc"), [2..4, 5..6]);
    assert_eq!(title_hits("🦊中文 Test", "中文"), [2..4]);
    assert_eq!(title_hits("🦊中文 Test", "🦊"), [0..2]);
    assert_eq!(title_hits("VisualStudioCode", "vsc"), [0..1, 6..7, 12..13]);
    assert!(title_hits("记事本", "jsb").is_empty());
    assert!(title_hits("Visual Studio Code", "vscode.com").is_empty());
    assert!(title_hits("abc العربية", "abc").is_empty());
    assert!(title_hits("abc", " ").is_empty());
    assert!(title_hits(&"x".repeat(769), "x").is_empty());
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Full = 0,
    Initials,
    Xiaohe,
    Microsoft,
    Ziranma,
}
const MODES: [Mode; 5] = [
    Mode::Full,
    Mode::Initials,
    Mode::Xiaohe,
    Mode::Microsoft,
    Mode::Ziranma,
];

impl Mode {
    fn scores(self) -> [i32; 3] {
        match self {
            Self::Full => [87, 73, 46],
            Self::Initials => [82, 59, 41],
            Self::Xiaohe | Self::Microsoft | Self::Ziranma => [86, 70, 43],
        }
    }
}

/// At most two codes: canonical plus the alternate spelling in the Rime scheme.
type Codes = [Option<[u8; 2]>; 2];

struct Syllable {
    full: String,
    shuangpin: [Codes; 3],
}
impl Syllable {
    fn new(plain: &str) -> Self {
        let full = normalize_umlaut(plain);
        let shuangpin = [
            double_pinyin(&full, Mode::Xiaohe),
            double_pinyin(&full, Mode::Microsoft),
            double_pinyin(&full, Mode::Ziranma),
        ];
        Self { full, shuangpin }
    }
    fn codes(&self, mode: Mode, first_only: bool, mut callback: impl FnMut(&str)) {
        match mode {
            Mode::Full => callback(&self.full),
            Mode::Initials => {
                if let Some(first) = self.full.chars().next() {
                    callback(&self.full[..first.len_utf8()]);
                }
            }
            _ => {
                for code in self.shuangpin[mode as usize - Mode::Xiaohe as usize]
                    .iter()
                    .flatten()
                {
                    if let Ok(text) = std::str::from_utf8(code) {
                        callback(text);
                        if first_only {
                            break;
                        }
                    }
                }
            }
        }
    }
    fn has_alternates(&self, mode: Mode) -> bool {
        match mode {
            Mode::Full | Mode::Initials => false,
            _ => self.shuangpin[mode as usize - Mode::Xiaohe as usize][1].is_some(),
        }
    }
}

enum Token {
    Literal(char),
    Han(Box<[Syllable]>),
}
impl Token {
    fn codes(&self, mode: Mode, first_only: bool, mut callback: impl FnMut(&str)) {
        match self {
            Self::Literal(ch) => callback(ch.encode_utf8(&mut [0; 4])),
            Self::Han(choices) => {
                for syllable in choices.iter() {
                    syllable.codes(mode, first_only, &mut callback);
                    if first_only {
                        break;
                    }
                }
            }
        }
    }
}

struct Spelling {
    tokens: Vec<Token>,
    primary: [String; MODES.len()],
    alternate: [bool; MODES.len()],
}
impl Spelling {
    fn new(label: &str) -> Option<Self> {
        let mut tokens = Vec::new();
        let mut has_han = false;
        let mut alternate = [false; MODES.len()];
        for c in label.chars() {
            if let Some(readings) = c.to_pinyin_multi() {
                let mut choices: Vec<Syllable> = Vec::new();
                for reading in readings {
                    let candidate = Syllable::new(reading.plain());
                    if !candidate.full.is_empty()
                        && !choices.iter().any(|p| p.full == candidate.full)
                    {
                        choices.push(candidate);
                    }
                }
                if !choices.is_empty() {
                    has_han = true;
                    for mode in MODES {
                        alternate[mode as usize] |=
                            choices.len() > 1 || choices.iter().any(|p| p.has_alternates(mode));
                    }
                    tokens.push(Token::Han(choices.into_boxed_slice()));
                    continue;
                }
            }
            if c.is_alphanumeric() {
                tokens.extend(c.to_lowercase().map(Token::Literal));
            }
        }
        if !has_han {
            return None;
        }
        let primary = std::array::from_fn(|i| {
            let mut value = String::new();
            for token in &tokens {
                let mut got_code = false;
                token.codes(MODES[i], true, |code| {
                    got_code = true;
                    value.push_str(code);
                });
                // Prevent unsupported syllables from fusing two unrelated codes.
                if !got_code {
                    value.push('\u{fffd}');
                }
            }
            value
        });
        Some(Self {
            tokens,
            primary,
            alternate,
        })
    }

    fn rank(&self, mode: Mode, query: &str) -> i32 {
        let scores = mode.scores();
        let mut rank = match_rank(&self.primary[mode as usize], query, scores);
        if self.alternate[mode as usize] && rank < scores[0] {
            // Track offsets through alternative syllables, not every full-name variant.
            rank = rank.max(if let Some(full) = self.from_tokens(mode, query, false) {
                scores[if full { 0 } else { 1 }]
            } else if rank < 0 && self.from_tokens(mode, query, true).is_some() {
                scores[2]
            } else {
                -1
            });
        }
        rank
    }

    fn from_tokens(&self, mode: Mode, query: &str, anywhere: bool) -> Option<bool> {
        debug_assert!(!query.is_empty() && query.is_ascii() && query.len() <= MAX_SPELLING_QUERY);
        let mut positions = 1u128;
        let end = 1u128 << query.len();
        let mut found = false;
        for (i, token) in self.tokens.iter().enumerate() {
            if anywhere {
                positions |= 1;
            }
            let mut next = 0u128;
            let mut reaches = false;
            while positions != 0 {
                let at = positions.trailing_zeros() as usize;
                positions &= positions - 1;
                let pending = &query[at..];
                token.codes(mode, false, |code| {
                    if pending.starts_with(code) {
                        next |= 1u128 << (at + code.len());
                    } else if code.starts_with(pending) {
                        reaches = true;
                    }
                });
            }
            if reaches || (next & end != 0) {
                if anywhere {
                    return Some(false);
                }
                if i + 1 == self.tokens.len() && (next & end != 0) {
                    return Some(true);
                }
                found = true;
            }
            positions = next & !end;
            if !anywhere && positions == 0 {
                break;
            }
        }
        found.then_some(false)
    }
}

// Key assignments follow the official Rime schemas:
//   https://github.com/rime/rime-double-pinyin/blob/master/double_pinyin_flypy.schema.yaml
//   https://github.com/rime/rime-double-pinyin/blob/master/double_pinyin_mspy.schema.yaml
//   https://github.com/rime/rime-double-pinyin/blob/master/double_pinyin.schema.yaml
fn double_pinyin(pinyin: &str, mode: Mode) -> Codes {
    // Rime retains these two consonant-only readings verbatim.
    match pinyin {
        "hm" => return [Some(*b"hm"), None],
        "ng" => return [Some(*b"ng"), None],
        _ => {}
    }
    let (initial, tail) = if let Some(t) = pinyin.strip_prefix("zh") {
        (b'v', t)
    } else if let Some(t) = pinyin.strip_prefix("ch") {
        (b'i', t)
    } else if let Some(t) = pinyin.strip_prefix("sh") {
        (b'u', t)
    } else {
        let Some(&head) = pinyin.as_bytes().first() else {
            return [None, None];
        };
        if matches!(head, b'a' | b'e' | b'o') {
            return zero_initial(pinyin, mode, head);
        }
        if !head.is_ascii_lowercase() {
            return [None, None];
        }
        (head, &pinyin[1..])
    };
    let Some(final_key) = final_key(tail, mode) else {
        return [None, None];
    };
    let alternate = if tail == "u" && matches!(initial, b'j' | b'q' | b'x' | b'y') {
        final_variant_for_umlaut(mode)
    } else if mode == Mode::Microsoft && matches!(tail, "ue" | "ve") {
        // Rime's Microsoft schema accepts both T and V for üe.
        Some(b'v')
    } else {
        None
    };
    [Some([initial, final_key]), alternate.map(|k| [initial, k])]
}

fn final_variant_for_umlaut(mode: Mode) -> Option<u8> {
    match mode {
        Mode::Microsoft => Some(b'y'),
        Mode::Xiaohe | Mode::Ziranma => Some(b'v'),
        _ => None,
    }
}

fn zero_initial(pinyin: &str, mode: Mode, head: u8) -> Codes {
    if mode == Mode::Microsoft {
        let primary = final_key(pinyin, mode).map(|key| [b'o', key]);
        let alternate = if pinyin == "ou" {
            Some(*b"ou")
        } else if head == b'o' {
            None
        } else {
            final_key(pinyin, mode).map(|key| [head, key])
        };
        return [primary, alternate.filter(|alt| Some(*alt) != primary)];
    }
    match pinyin {
        "a" | "e" | "o" => [Some([head, head]), None],
        "ang" => [Some(*b"ah"), None],
        "eng" => [Some(*b"eg"), None],
        "ai" | "an" | "ao" | "ei" | "en" | "ou" => [
            Some([head, pinyin.as_bytes()[1]]),
            final_key(pinyin, mode).map(|key| [head, key]),
        ],
        "er" => [Some(*b"er"), None],
        _ => [None, None],
    }
}

fn final_key(tail: &str, mode: Mode) -> Option<u8> {
    let xiaohe = mode == Mode::Xiaohe;
    let microsoft = mode == Mode::Microsoft;
    Some(match tail {
        "v" if microsoft => b'y',
        "a" | "e" | "i" | "o" | "u" | "v" => tail.as_bytes()[0],
        "iu" => b'q',
        "ei" => {
            if xiaohe {
                b'w'
            } else {
                b'z'
            }
        }
        "uan" => b'r',
        "van" if !xiaohe => b'r',
        "er" if microsoft => b'r',
        "ue" | "ve" => b't',
        "un" => {
            if xiaohe {
                b'y'
            } else {
                b'p'
            }
        }
        "vn" if !xiaohe => b'p',
        "uo" => b'o',
        "ie" => {
            if xiaohe {
                b'p'
            } else {
                b'x'
            }
        }
        "ong" | "iong" => b's',
        "ing" if microsoft => b';',
        "ing" | "uai" => {
            if xiaohe {
                b'k'
            } else {
                b'y'
            }
        }
        "ai" => {
            if xiaohe {
                b'd'
            } else {
                b'l'
            }
        }
        "en" => b'f',
        "eng" => b'g',
        "iang" | "uang" => {
            if xiaohe {
                b'l'
            } else {
                b'd'
            }
        }
        "ang" => b'h',
        "ian" => b'm',
        "an" => b'j',
        "ou" => {
            if xiaohe {
                b'z'
            } else {
                b'b'
            }
        }
        "ia" | "ua" => {
            if xiaohe {
                b'x'
            } else {
                b'w'
            }
        }
        "iao" => {
            if xiaohe {
                b'n'
            } else {
                b'c'
            }
        }
        "ao" => {
            if xiaohe {
                b'c'
            } else {
                b'k'
            }
        }
        "ui" => b'v',
        "in" => {
            if xiaohe {
                b'b'
            } else {
                b'n'
            }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn english_acronyms_and_compact_names() {
        let code = SearchKey::new("Visual Studio Code");
        for q in ["VSC", "vscode", "visualstudiocode", "StuDiO CoDe"] {
            assert!(code.rank(q) > 0, "query {q}");
        }
        assert!(code.rank("code") > 0);
        assert!(code.rank("visual studio code") > code.rank("vsc"));
        assert_eq!(code.rank("vsz"), -1);
        assert!(SearchKey::new("PowerShell").rank("PS") > 0);
        assert!(SearchKey::new("OBSStudio").rank("OS") > 0);
        assert_eq!(SearchKey::new("ABC").rank("AC"), -1);
    }

    #[test]
    fn full_pinyin_initials_and_xiaohe() {
        let app = SearchKey::new("微信");
        for q in ["微信", "weixin", "wei xin", "WX", "wwxb", "WW XB"] {
            assert!(app.rank(q) > 0, "query {q}");
        }
        assert!(app.rank("微信") > app.rank("weixin"));
        assert_eq!(app.rank("wxyz"), -1);
        let app = SearchKey::new("QQ音乐");
        for q in ["qqyinyue", "yinyue", "qqyy", "qqybyt"] {
            assert!(app.rank(q) > 0, "query {q}");
        }
    }

    #[test]
    fn polyphonic_multi_character_combinations() {
        let app = SearchKey::new("重庆音乐");
        for q in ["chongqingyinyue", "isqkybyt", "cqyy", "yinyue"] {
            // Substring pinyin queries and a polyphonic spelling may be lower ranked,
            // but all valid combinations still surface the same title.
            assert!(app.rank(q) > 0, "query {q}");
        }
        assert_eq!(app.rank("cqyzz"), -1);
        assert_eq!(app.rank(&"v".repeat(MAX_SPELLING_QUERY + 1)), -1);
    }

    #[test]
    fn xiaohe_initials_finals_and_zero_initials() {
        for (pinyin, expected) in [
            ("shuang", *b"ul"),
            ("pin", *b"pb"),
            ("chong", *b"is"),
            ("zhong", *b"vs"),
            ("yue", *b"yt"),
            ("nve", *b"nt"),
            ("ang", *b"ah"),
            ("an", *b"an"),
            ("a", *b"aa"),
            ("er", *b"er"),
            ("en", *b"en"),
        ] {
            assert_eq!(
                double_pinyin(pinyin, Mode::Xiaohe)[0],
                Some(expected),
                "{pinyin}"
            );
        }
        assert_eq!(double_pinyin("ng", Mode::Xiaohe), [Some(*b"ng"), None]);
    }

    #[test]
    fn reusable_query_matches_the_simple_api() {
        let query = SearchQuery::new("vsc");
        for name in [
            "Visual Studio Code",
            "Video Setup Controller",
            "微信",
            "VSC",
        ] {
            let key = SearchKey::new(name);
            assert_eq!(key.rank_query(&query), key.rank("vsc"));
        }
    }

    fn score(name: &str, query: &str, mode: ShuangpinScheme) -> i32 {
        SearchKey::new(name).rank_query_with(&SearchQuery::new(query), mode)
    }

    #[test]
    fn only_the_selected_shuangpin_scheme_is_searched() {
        use ShuangpinScheme::*;
        for (q, scheme) in [("bw jk", Xiaohe), ("bz j;", Microsoft), ("bz jy", Ziranma)] {
            assert!(score("北京", q, scheme) > 0, "{q} {scheme:?}");
            assert_eq!(score("北京", q, Off), -1, "{q}");
            for other in [Xiaohe, Microsoft, Ziranma] {
                if other != scheme {
                    assert!(score("北京", q, other) < 86, "{q} {other:?}");
                }
            }
        }
        for scheme in [Off, Xiaohe, Microsoft, Ziranma] {
            for q in ["北京", "beijing", "bj"] {
                assert!(score("北京", q, scheme) > 0);
            }
            assert!(score("Visual Studio Code", "VSC", scheme) > 0);
        }
    }

    #[test]
    fn microsoft_semicolon_and_alternative_vowels() {
        use Mode::Microsoft;
        for (pinyin, expected) in [
            ("ing", [None, None]),
            ("jing", [Some(*b"j;"), None]),
            ("ai", [Some(*b"ol"), Some(*b"al")]),
            ("ou", [Some(*b"ob"), Some(*b"ou")]),
            ("er", [Some(*b"or"), Some(*b"er")]),
            ("a", [Some(*b"oa"), Some(*b"aa")]),
            ("o", [Some(*b"oo"), None]),
            ("ju", [Some(*b"ju"), Some(*b"jy")]),
            ("nve", [Some(*b"nt"), Some(*b"nv")]),
        ] {
            assert_eq!(double_pinyin(pinyin, Microsoft), expected, "{pinyin}");
        }
        for q in ["olhk", "alhk"] {
            assert!(score("爱好", q, ShuangpinScheme::Microsoft) > 0, "{q}");
        }
    }

    #[test]
    fn ziranma_differs_from_xiaohe_for_final_keys() {
        for (pinyin, expected) in [
            ("jing", *b"jy"),
            ("shuang", *b"ud"),
            ("xiao", *b"xc"),
            ("bei", *b"bz"),
            ("yun", *b"yp"),
            ("jie", *b"jx"),
            ("xin", *b"xn"),
        ] {
            assert_eq!(
                double_pinyin(pinyin, Mode::Ziranma)[0],
                Some(expected),
                "{pinyin}"
            );
        }
    }

    #[test]
    fn shuangpin_scheme_config_roundtrip() {
        use ShuangpinScheme::*;
        assert_eq!(ShuangpinScheme::default(), Xiaohe);
        for (scheme, json) in [
            (Off, "\"Off\""),
            (Xiaohe, "\"Xiaohe\""),
            (Microsoft, "\"Microsoft\""),
            (Ziranma, "\"Ziranma\""),
        ] {
            assert_eq!(serde_json::to_string(&scheme).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<ShuangpinScheme>(json).unwrap(),
                scheme
            );
        }
    }
}
