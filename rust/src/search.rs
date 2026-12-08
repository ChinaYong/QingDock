//! Name search keys. Construct them when refreshing the app index, not when painting results.
use pinyin::ToPinyinMulti;

const MAX_SPELLING_QUERY: usize = 96;

pub struct SearchQuery {
    literal: String,
    compact: String,
    spelling: String,
}

impl SearchQuery {
    pub fn new(input: &str) -> Self {
        let literal = input.trim().to_lowercase();
        let compact = compact_alphanumerics(&literal);
        let spelling = compact_alphanumerics(&normalize_umlaut(&literal));
        Self {
            literal,
            compact,
            spelling,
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

    pub fn rank_query(&self, query: &SearchQuery) -> i32 {
        let mut rank = match_rank(&self.literal, &query.literal, [100, 80, 50]);
        if rank >= 80 || query.compact.is_empty() {
            return rank;
        }
        rank = rank
            .max(match_rank(&self.compact, &query.compact, [97, 76, 48]))
            .max(match_rank(&self.acronym, &query.compact, [89, 63, -1]))
            .max(match_rank(&self.short_name, &query.compact, [89, 62, -1]));
        if let Some(spelling) = &self.spelling {
            if rank < 80
                && !query.spelling.is_empty()
                && query.spelling.len() <= MAX_SPELLING_QUERY
                && query.spelling.is_ascii()
            {
                rank = rank.max(spelling.rank(&query.spelling));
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
fn english_aliases(name: &str) -> (String, String) {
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
    if words.len() < 2 {
        return (String::new(), String::new());
    }
    let acronym = words
        .iter()
        .map(|word| word.as_bytes()[0].to_ascii_lowercase() as char)
        .collect::<String>();
    let last = words.last().expect("at least two words").to_ascii_lowercase();
    let short = format!("{}{last}", &acronym[..acronym.len() - 1]);
    (acronym, short)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Full = 0,
    Initials = 1,
    Xiaohe = 2,
}
const MODES: [(Mode, [i32; 3]); 3] = [
    (Mode::Full, [87, 73, 46]),
    (Mode::Initials, [82, 59, 41]),
    (Mode::Xiaohe, [86, 70, 43]),
];

struct Syllable {
    full: String,
    shuangpin: Option<[u8; 2]>,
}
impl Syllable {
    fn new(plain: &str) -> Self {
        let full = normalize_umlaut(plain);
        let shuangpin = xiaohe(&full);
        Self { full, shuangpin }
    }
    fn code(&self, mode: Mode) -> Option<&str> {
        match mode {
            Mode::Full => Some(&self.full),
            Mode::Initials => self.full.get(..self.full.chars().next()?.len_utf8()),
            Mode::Xiaohe => self.shuangpin.as_ref().and_then(|b| std::str::from_utf8(b).ok()),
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
                    if let Some(code) = syllable.code(mode) {
                        callback(code);
                    }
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
    primary: [String; 3],
    alternate: bool,
}
impl Spelling {
    fn new(label: &str) -> Option<Self> {
        let mut tokens = Vec::new();
        let mut has_han = false;
        let mut alternate = false;
        for c in label.chars() {
            if let Some(readings) = c.to_pinyin_multi() {
                let mut choices: Vec<Syllable> = Vec::new();
                for reading in readings {
                    let candidate = Syllable::new(reading.plain());
                    if !candidate.full.is_empty() && !choices.iter().any(|p| p.full == candidate.full) {
                        choices.push(candidate);
                    }
                }
                if !choices.is_empty() {
                    has_han = true;
                    alternate |= choices.len() > 1;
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
                token.codes(MODES[i].0, true, |code| {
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

    fn rank(&self, query: &str) -> i32 {
        let mut best = -1;
        for (mode, scores) in MODES {
            let mut rank = match_rank(&self.primary[mode as usize], query, scores);
            if self.alternate && rank < scores[0] {
                // Only compute alternative combinations when the cached key isn't
                // already exact. Each step tracks query offsets, not name variants.
                rank = rank.max(if let Some(full) = self.from_tokens(mode, query, false) {
                    scores[if full { 0 } else { 1 }]
                } else if rank < 0 && self.from_tokens(mode, query, true).is_some() {
                    scores[2]
                } else {
                    -1
                });
            }
            best = best.max(rank);
        }
        best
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

// 小鹤双拼 key assignment. Reference: Rime's official 小鹤 schema,
// https://github.com/rime/rime-double-pinyin/blob/master/double_pinyin_flypy.schema.yaml
fn xiaohe(pinyin: &str) -> Option<[u8; 2]> {
    let (initial, tail) = if let Some(t) = pinyin.strip_prefix("zh") {
        (b'v', t)
    } else if let Some(t) = pinyin.strip_prefix("ch") {
        (b'i', t)
    } else if let Some(t) = pinyin.strip_prefix("sh") {
        (b'u', t)
    } else {
        let &head = pinyin.as_bytes().first()?;
        if !head.is_ascii_lowercase() {
            return None;
        }
        if matches!(head, b'a' | b'e' | b'o') {
            return match pinyin {
                "a" | "e" | "o" => Some([head, head]),
                "ang" => Some(*b"ah"),
                "eng" => Some(*b"eg"),
                "ai" | "an" | "ao" | "ei" | "en" | "er" | "ou" => {
                    Some([head, pinyin.as_bytes()[1]])
                }
                _ => None,
            };
        }
        (head, pinyin.get(1..)?)
    };
    let final_key = match tail {
        "a" | "e" | "i" | "o" | "u" | "v" => tail.as_bytes()[0],
        "iu" => b'q',
        "ei" => b'w',
        "uan" => b'r',
        "ue" | "ve" => b't',
        "un" => b'y',
        "uo" => b'o',
        "ie" => b'p',
        "ong" | "iong" => b's',
        "ing" | "uai" => b'k',
        "ai" => b'd',
        "en" => b'f',
        "eng" => b'g',
        "iang" | "uang" => b'l',
        "ang" => b'h',
        "ian" => b'm',
        "an" => b'j',
        "ou" => b'z',
        "ia" | "ua" => b'x',
        "iao" => b'n',
        "ao" => b'c',
        "ui" => b'v',
        "in" => b'b',
        _ => return None,
    };
    Some([initial, final_key])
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
            assert_eq!(xiaohe(pinyin), Some(expected), "{pinyin}");
        }
        assert_eq!(xiaohe("ng"), None);
    }

    #[test]
    fn reusable_query_matches_the_simple_api() {
        let query = SearchQuery::new("vsc");
        for name in ["Visual Studio Code", "Video Setup Controller", "微信", "VSC"] {
            let key = SearchKey::new(name);
            assert_eq!(key.rank_query(&query), key.rank("vsc"));
        }
    }
}
