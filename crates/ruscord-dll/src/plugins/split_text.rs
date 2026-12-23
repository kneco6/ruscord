//! Cuts a message that is too long into parts that read well on their own.

/// More parts than this from one Enter would be a flood.
pub const MAX_PARTS: usize = 5;

const FENCE: &str = "```";
/// Closes a code block that goes on in the next part.
const CLOSE: &str = "\n```";

/// How long Discord says a text is: in UTF-16 units.
pub fn count(text: &str) -> usize {
    text.encode_utf16().count()
}

/// How to cut one message into the fewest parts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    max: usize,
    /// A nice place to cut counts only after this many units.
    floor: usize,
    pub parts: usize,
}

/// What goes out now, and what the next message starts with.
#[derive(Debug, PartialEq)]
pub struct Cut {
    pub part: String,
    pub rest: String,
}

impl Plan {
    /// `None` if `text` cannot be cut cleanly into at most `MAX_PARTS` parts of
    /// `max` units.
    pub fn new(text: &str, max: usize) -> Option<Plan> {
        // The later a cut has to be, the fewer parts, but the worse the places.
        let plans = [max / 2, max / 4 * 3, max / 10 * 9].map(|floor| {
            let mut plan = Plan { max, floor, parts: 0 };
            let mut left = text.to_string();
            while !left.is_empty() {
                plan.parts += 1;
                if plan.parts > MAX_PARTS {
                    return None;
                }
                left = plan.cut(&left)?.rest;
            }
            Some(plan)
        });
        plans.into_iter().flatten().min_by_key(|p| p.parts)
    }

    /// The next part of `text`. Always makes progress, or is `None`.
    pub fn cut(&self, text: &str) -> Option<Cut> {
        if count(text) <= self.max {
            return Some(Cut { part: text.into(), rest: String::new() });
        }
        let marks = Marks::read(text);
        // The last place of each kind, after the floor and anywhere.
        let mut late = [None; KINDS];
        let mut any = [None; KINDS];
        let mut units = 0;
        for (at, c) in text.char_indices() {
            if units > self.max {
                break;
            }
            if let Some(kind) = marks.place(text, at, c, units, self.max) {
                any[kind as usize] = Some(at);
                if units >= self.floor {
                    late[kind as usize] = Some(at);
                }
            }
            units += c.len_utf16();
        }
        let nice = late[..Kind::Char as usize].iter().flatten().next();
        let at = *nice.or(any.iter().flatten().next())?;
        let cut = marks.split(text, at);
        (count(&cut.rest) < count(text)).then_some(cut)
    }
}

/// What means something only as it is: code, mentions, links and emoji codes,
/// as (start, end).
pub fn untouchable(text: &str) -> Vec<(usize, usize)> {
    let marks = Marks::read(text);
    let blocks = marks.blocks.iter().map(|b| (b.open, b.close + FENCE.len()));
    marks.whole.iter().copied().chain(blocks).collect()
}

/// Places to cut, best first.
#[derive(Clone, Copy)]
enum Kind {
    Paragraph,
    Line,
    CodeLine,
    Space,
    /// A space that may belong to a mention like `@Two Words`.
    LooseSpace,
    CodeSpace,
    Char,
    CodeChar,
}

const KINDS: usize = Kind::CodeChar as usize + 1;

struct Block<'a> {
    open: usize,
    language: &'a str,
    /// Where the code starts and where the closing fence does.
    body: usize,
    close: usize,
}

/// What must not be cut like plain text.
struct Marks<'a> {
    blocks: Vec<Block<'a>>,
    /// Mentions, links, emoji codes and inline code, as (start, end).
    whole: Vec<(usize, usize)>,
}

impl<'a> Marks<'a> {
    fn read(text: &'a str) -> Marks<'a> {
        let mut marks = Marks { blocks: Vec::new(), whole: Vec::new() };
        let mut at = 0;
        while let Some(block) = next_block(text, at) {
            marks.read_plain(text, at, block.open);
            at = block.close + FENCE.len();
            marks.blocks.push(block);
        }
        marks.read_plain(text, at, text.len());
        marks
    }

    fn read_plain(&mut self, text: &str, from: usize, to: usize) {
        let mut at = from;
        while let Some(c) = text[at..to].chars().next() {
            let len = whole(&text[at..to]).unwrap_or(0);
            if len > 0 {
                self.whole.push((at, at + len));
            }
            at += len.max(c.len_utf8());
        }
    }

    /// The code block that `at` is behind the start and before the end of.
    fn block(&self, at: usize) -> Option<&Block<'a>> {
        self.blocks.iter().find(|b| b.open < at && at < b.close + FENCE.len())
    }

    /// What kind of place there is in front of `c`, which is at `at`.
    fn place(&self, text: &str, at: usize, c: char, units: usize, max: usize) -> Option<Kind> {
        // Discord refuses a blank message.
        if text[..at].trim().is_empty() || text[at..].trim().is_empty() {
            return None;
        }
        if let Some(b) = self.block(at) {
            let fits = units + count(CLOSE) <= max && b.body <= at && at <= b.close;
            // Nor should there be an empty block.
            if !fits || text[b.body..at].trim().is_empty() || text[at..b.close].trim().is_empty() {
                return None;
            }
            return match c {
                '\n' => Some(Kind::CodeLine),
                ' ' | '\t' => Some(Kind::CodeSpace),
                _ => (!joined(&text[..at], c)).then_some(Kind::CodeChar),
            };
        }
        if self.whole.iter().any(|&(start, end)| start < at && at < end) {
            return None;
        }
        match c {
            '\n' if text[at + 1..].trim_start_matches('\r').starts_with('\n') => Some(Kind::Paragraph),
            '\n' => Some(Kind::Line),
            // Behind a line break there is a better place: the line break.
            _ if self.blocks.iter().any(|b| b.open == at) => (!text[..at].ends_with('\n')).then_some(Kind::Line),
            _ if self.blocks.iter().any(|b| b.close + FENCE.len() == at) => Some(Kind::Line),
            c if c.is_whitespace() => Some(if in_mention(&text[..at]) { Kind::LooseSpace } else { Kind::Space }),
            _ => (!joined(&text[..at], c)).then_some(Kind::Char),
        }
    }

    fn split(&self, text: &str, at: usize) -> Cut {
        let (part, rest) = text.split_at(at);
        match self.block(at) {
            Some(b) => {
                // The new message has a line break here anyway.
                let rest = rest.strip_prefix('\n').unwrap_or(rest);
                Cut { part: format!("{part}{CLOSE}"), rest: format!("{FENCE}{}\n{rest}", b.language) }
            }
            // Discord drops blank lines at the start of a message.
            None if rest.starts_with(['\n', '\r']) => Cut { part: part.into(), rest: rest.trim_start_matches(['\n', '\r']).into() },
            None if rest.starts_with(char::is_whitespace) => Cut { part: part.into(), rest: rest.chars().skip(1).collect() },
            None => Cut { part: part.into(), rest: rest.into() },
        }
    }
}

/// The next code block that is also closed.
fn next_block(text: &str, from: usize) -> Option<Block<'_>> {
    let open = from + text[from..].find(FENCE)?;
    let start = open + FENCE.len();
    let named = text[start..].find(|c: char| !(c.is_ascii_alphanumeric() || "_+-.#".contains(c)));
    let (language, body) = match named {
        Some(len) if text[start + len..].starts_with('\n') => (&text[start..start + len], start + len + 1),
        _ => ("", start),
    };
    let close = body + text[body..].find(FENCE)?;
    Some(Block { open, language, body, close })
}

/// The length of what `text` starts with, if that must stay in one piece.
fn whole(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    match bytes.first()? {
        b'h' if text.starts_with("http://") || text.starts_with("https://") => Some(text.find(char::is_whitespace).unwrap_or(text.len())),
        // Mentions, emojis, times, links without a preview; a command's name may have spaces.
        b'<' => {
            let end = text.find('>')?;
            let known = ["<@", "<#", "<:", "<a:", "<t:", "<id:", "<http", "</"].iter().any(|s| text.starts_with(s));
            let inside = &text[..end];
            let spaces = inside.contains('\n') || (!text.starts_with("</") && inside.contains(char::is_whitespace));
            (known && !spaces).then_some(end + 1)
        }
        b':' => {
            let len = bytes[1..].iter().position(|b| !(b.is_ascii_alphanumeric() || b"_~+-".contains(b)))?;
            (len >= 2 && bytes[1 + len] == b':').then_some(len + 2)
        }
        b'[' => {
            let line = text.lines().next()?;
            let middle = line.find("](")?;
            let link = &line[middle + 2..];
            link.starts_with("http").then(|| link.find(')')).flatten().map(|end| middle + 2 + end + 1)
        }
        b'`' => {
            let ticks = bytes.iter().take_while(|b| **b == b'`').count();
            let line = text.lines().next()?;
            line[ticks..].find(&line[..ticks]).map(|end| ticks + end + ticks)
        }
        _ => None,
    }
}

/// Whether what follows `text` may still belong to the name of a role, person
/// or channel: the box shows those by name, and names can have spaces.
fn in_mention(text: &str) -> bool {
    const LONGEST: usize = 40;
    let line = text.rsplit('\n').next().unwrap_or(text);
    let mut later = None;
    for (n, c) in line.chars().rev().enumerate() {
        if n > LONGEST {
            return false;
        }
        // `# ` starts a heading.
        if matches!(c, '@' | '#') && later.is_some_and(|l: char| !l.is_whitespace() && l != c) {
            return true;
        }
        later = Some(c);
    }
    false
}

/// Whether `c` belongs to the character that `before` ends with.
fn joined(before: &str, c: char) -> bool {
    const JOINER: char = '\u{200D}';
    let flag = |c: char| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c);
    let mark = matches!(c, '\u{300}'..='\u{36F}' | JOINER | '\u{20D0}'..='\u{20FF}' | '\u{FE00}'..='\u{FE0F}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}');
    // Two of these letters make one flag.
    mark || before.ends_with(JOINER) || (flag(c) && before.chars().rev().take_while(|c| flag(*c)).count() % 2 == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str, max: usize) -> Option<Vec<String>> {
        let plan = Plan::new(text, max)?;
        let mut parts = Vec::new();
        let mut left = text.to_string();
        while !left.is_empty() {
            let cut = plan.cut(&left).unwrap();
            assert!(count(&cut.part) <= max, "{} units: {:?}", count(&cut.part), cut.part);
            assert!(!cut.part.trim().is_empty());
            parts.push(cut.part);
            left = cut.rest;
        }
        assert_eq!(parts.len(), plan.parts);
        Some(parts)
    }

    fn parts(text: &str, max: usize) -> Vec<String> {
        all(text, max).unwrap_or_else(|| panic!("no way to cut {text:?}"))
    }

    #[test]
    fn short_text_stays_whole() {
        assert_eq!(parts("hello", 5), ["hello"]);
        assert_eq!(count("a😀é"), 4, "as Discord counts");
        assert_eq!(parts("😀😀", 4), ["😀😀"]);
    }

    #[test]
    fn cuts_at_the_best_place() {
        // A blank line, else a line end, else a space.
        assert_eq!(parts("aaaa bbbb\n\ncc\ndd ee", 16), ["aaaa bbbb", "cc\ndd ee"]);
        assert_eq!(parts("aaaa bbbb\ncc dd ee", 13), ["aaaa bbbb", "cc dd ee"]);
        assert_eq!(parts("aaaa bbbb cccc", 12), ["aaaa bbbb", "cccc"]);
        // The space itself may be the one that does not fit.
        assert_eq!(parts("aaaa bbbb", 4), ["aaaa", "bbbb"]);
        // A place near the start would waste most of the part.
        assert_eq!(parts("a\nbbbb cccc dddd", 11), ["a\nbbbb cccc", "dddd"]);
    }

    #[test]
    fn a_long_word_is_cut_only_if_it_must_be() {
        assert_eq!(parts("a bbbbbbbbbbbb", 12), ["a", "bbbbbbbbbbbb"]);
        assert_eq!(parts("aaaaaaaaaa", 4), ["aaaa", "aaaa", "aa"]);
        // Not inside an emoji, a letter with its accent, or a flag.
        assert_eq!(parts("aaa👩‍💻b", 7), ["aaa", "👩‍💻b"]);
        assert_eq!(parts("aae\u{301}a", 3), ["aa", "e\u{301}a"]);
        assert_eq!(parts("a🇩🇪🇩🇪", 7), ["a🇩🇪", "🇩🇪"]);
    }

    #[test]
    fn code_blocks_are_closed_and_opened_again() {
        let text = "```rust\nlet a = 1;\nlet b = 2;\nlet c = 3;\n```";
        assert_eq!(parts(text, 36), ["```rust\nlet a = 1;\nlet b = 2;\n```", "```rust\nlet c = 3;\n```"]);
        // Without a language, and with text around it.
        assert_eq!(parts("```\naaaa\nbbbb\n``` end", 16), ["```\naaaa\n```", "```\nbbbb\n``` end"]);
        // Indentation is part of the code.
        assert_eq!(parts("```\naaaa\n    b\n    c\n```", 20), ["```\naaaa\n    b\n```", "```\n    c\n```"]);
    }

    #[test]
    fn a_cut_leaves_no_empty_code_block() {
        // In front of the block, not behind its first or last line.
        assert_eq!(parts("intro text\n```\naaaa\n```", 20), ["intro text", "```\naaaa\n```"]);
        for max in 14..24 {
            for part in parts("```\naaaa bbbb\ncccc dddd\n```\nafter that", max) {
                assert!(!part.replace('\n', "").contains("``````"), "{max}: {part:?}");
                assert_eq!(part.matches("```").count() % 2, 0, "{max}: {part:?}");
            }
        }
    }

    #[test]
    fn a_block_without_an_end_is_plain_text() {
        assert_eq!(parts("```aaaa bbbb cccc", 12), ["```aaaa bbbb", "cccc"]);
    }

    #[test]
    fn mentions_links_and_emojis_stay_whole() {
        for token in [
            "<@123456789012345678>",
            "<@&123456789012345678>",
            "<#123456789012345678>",
            "<a:party:123456789012345678>",
            "</play song:123456789012345678>",
            "https://example.com/a/b?c=d",
            "[some words](https://example.com)",
            ":slight_smile:",
            "`let a = b`",
            "``a ` b c``",
        ] {
            for max in count(token) + 1..count(token) + 12 {
                let text = format!("aaaa bb{token}cc dddd eeee");
                let Some(parts) = all(&text, max) else { continue };
                assert!(parts.iter().any(|p| p.contains(token)), "{max}: {parts:?}");
            }
        }
    }

    #[test]
    fn a_name_with_spaces_is_not_the_first_choice() {
        assert_eq!(parts("aaaa bbbb @Big Role cccc", 18), ["aaaa bbbb", "@Big Role cccc"]);
        // But a heading or a number sign is no mention.
        assert_eq!(parts("# aaaa bbbb cccc", 14), ["# aaaa bbbb", "cccc"]);
    }

    #[test]
    fn what_cannot_be_cut_is_refused() {
        assert_eq!(all(&format!("https://example.com/{}", "a".repeat(100)), 50), None);
        assert_eq!(all(&"aaaa\n".repeat(100), 50), None, "more than five parts");
        assert_eq!(all("aaaa bbbb", 0), None);
    }

    #[test]
    fn five_full_parts_are_reached() {
        // Cutting at the first nice place would take more than five.
        let paragraph = format!("{}\n\n", "word ".repeat(23).trim_end());
        let text = paragraph.repeat(16);
        assert!(count(&text) > 1800);
        assert!(all(&text, 400).is_some_and(|p| p.len() == 5));
    }

    /// Nothing but spaces, line breaks and repeated fences may differ.
    #[test]
    fn no_text_is_ever_lost() {
        // None of these can be read as the language of a block.
        let words = [",", "wörd", "\n", "\n\n", " ", "  ", "```\n", "```", "`x y`", "<@1234>", ":ok:", "https://a.b/c", "😀", "e\u{301}", "@Role Name", "<", ">", "[a b](https://c.d)", "\t", "\r\n", "~~~~~~~~~~~~~~~~~~"];
        let bare = |t: &str| t.chars().filter(|c| !c.is_whitespace() && *c != '`').collect::<String>();
        let mut seed = 7u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let mut done = 0;
        for _ in 0..5_000 {
            let text: String = (0..1 + next(40)).map(|_| words[next(words.len())]).collect();
            let max = 20 + next(60);
            if text.trim().is_empty() {
                continue;
            }
            let Some(parts) = all(&text, max) else { continue };
            assert_eq!(bare(&parts.concat()), bare(&text), "{text:?} at {max}");
            done += 1;
        }
        assert!(done > 2_500, "{done}");
    }
}
