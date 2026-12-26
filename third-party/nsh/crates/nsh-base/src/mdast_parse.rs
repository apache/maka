//! Markdown text read into a tree by `markdown-rs`, around its faults.

use markdown::{ParseOptions, mdast::Node};

use crate::{
    mdast_tree::shift,
    text_view::markdown::container::{fence_closes, fence_opens, strip_containers},
};

/// `text` parsed by `markdown-rs`, without three of its faults:
///
/// - A list item ends the fenced code, the math or the HTML left open in it.
///   `markdown-rs` 1.0.0 ends them one line late, and panics when that line
///   starts a list of another kind (`` - ```\n1. a ``, wooorm/markdown-rs#299).
///   So the text is read in parts, split before such lines ([`list_breaks`]).
///   A reference and its definition on two sides of a split do not meet.
/// - After front matter that nothing closes (`---\n- a\n- b`) it reads lists
///   and quotes as text, or panics on them (wooorm/markdown-rs#284). So the
///   text is read without front matter unless a line closes it.
/// - It panics on a few more inputs. They are an `Err`, as is MDX that cannot
///   be read, where panics unwind; on the web, where they do not, they still
///   end the app.
pub(crate) fn to_mdast(text: &str, mut options: ParseOptions) -> Result<Node, String> {
    if options.constructs.frontmatter {
        let start = text.strip_prefix('\u{feff}').unwrap_or(text);
        options.constructs.frontmatter = frontmatter(start) > 0;
    }
    let options = &options;
    let breaks = list_breaks(text, options);
    if breaks.is_empty() {
        return read(text, options);
    }
    read_parts(text, &breaks, options).or_else(|_| read(text, options))
}

fn read(text: &str, options: &ParseOptions) -> Result<Node, String> {
    // Nothing the parser changes outlives a panic.
    let parse = std::panic::AssertUnwindSafe(|| markdown::to_mdast(text, options));
    match std::panic::catch_unwind(parse) {
        Ok(read) => read.map_err(|error| error.to_string()),
        Err(_) => Err("the parser failed on this text".to_owned()),
    }
}

/// `text` read in parts that start at `starts` (and at its start), as one tree.
fn read_parts(text: &str, starts: &[usize], options: &ParseOptions) -> Result<Node, String> {
    let mut root = read(&text[..starts[0]], options)?;
    let mut lines = 0;
    let mut before = 0;
    for (i, &start) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(text.len());
        lines += text[before..start].bytes().filter(|&b| b == b'\n').count();
        before = start;
        let mut part = read(&text[start..end], options)?;
        shift(&mut part, start, lines);
        if let (Some(whole), Some(part)) = (root.position_mut(), part.position()) {
            whole.end = part.end.clone();
        }
        if let (Some(children), Some(added)) = (root.children_mut(), part.children_mut()) {
            children.append(added);
        }
    }
    Ok(root)
}

/// A line without its indentation, and the column it starts at.
#[derive(Clone, Copy)]
struct Line<'a> {
    rest: &'a str,
    column: usize,
}

impl<'a> Line<'a> {
    fn new(line: &'a str, mut column: usize) -> Self {
        let mut spaces = 0;
        for b in line.bytes() {
            match b {
                b' ' => column += 1,
                b'\t' => column += 4 - column % 4,
                _ => break,
            }
            spaces += 1;
        }
        Line {
            rest: &line[spaces..],
            column,
        }
    }

    /// The list item the line starts in a container whose content is at
    /// `base`, and the item's own first line.
    fn item(self, base: usize) -> Option<(Item, Line<'a>)> {
        if self.rest.is_empty() || self.column - base >= 4 || self.is_thematic_break() {
            return None;
        }
        if let Some(label) = self.rest.strip_prefix("[^") {
            // A footnote's content is four columns in, but for its first line's.
            let end = label.find(']').filter(|&end| end > 0)?;
            let content = label[end..].strip_prefix("]:")?;
            let item = Item {
                marker: FOOTNOTE,
                column: base + 4,
                interrupts: false,
            };
            let column = item.column;
            let rest = content.trim_start_matches([' ', '\t']);
            return Some((item, Line { rest, column }));
        }
        let bytes = self.rest.as_bytes();
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        let marker = *bytes.get(digits)?;
        if !match marker {
            b'-' | b'*' | b'+' => digits == 0,
            b'.' | b')' => (1..=9).contains(&digits),
            _ => false,
        } || !matches!(bytes.get(digits + 1), None | Some(b' ' | b'\t'))
        {
            return None;
        }
        let end = self.column + digits + 1;
        let content = Line::new(&self.rest[digits + 1..], end);
        // Five columns on is indented code.
        let column = if content.rest.is_empty() || content.column > end + 4 {
            end + 1
        } else {
            content.column
        };
        let interrupts = !content.rest.is_empty() && (digits == 0 || &self.rest[..digits] == "1");
        let item = Item {
            marker,
            column,
            interrupts,
        };
        Some((item, content))
    }

    fn is_thematic_break(self) -> bool {
        let first = self.rest.as_bytes()[0];
        matches!(first, b'-' | b'*' | b'_')
            && self
                .rest
                .bytes()
                .all(|b| b == first || b == b' ' || b == b'\t')
            && self.rest.bytes().filter(|&b| b == first).count() >= 3
    }
}

/// The marker of a footnote's definition, which holds blocks as an item does.
const FOOTNOTE: u8 = b'[';

/// A list item, or a footnote's definition.
struct Item {
    /// The marker, or the character after its number: another one is
    /// another list.
    marker: u8,
    /// Where its content starts.
    column: usize,
    /// Whether it can follow a paragraph's line.
    interrupts: bool,
}

/// A block that takes every line until its end or its container's.
enum Open {
    Fence(u8, usize),
    Math(usize),
    Html(&'static str),
}

impl Open {
    /// The one `line` starts and does not end.
    fn new(line: &str, options: &ParseOptions) -> Option<Self> {
        let constructs = &options.constructs;
        if constructs.code_fenced
            && let Some((ch, len)) = fence_opens(line)
        {
            return Some(Open::Fence(ch, len));
        }
        if constructs.math_flow && line.starts_with("$$") {
            let len = line.bytes().take_while(|&b| b == b'$').count();
            return (!line[len..].contains('$')).then_some(Open::Math(len));
        }
        if constructs.html_flow && line.starts_with('<') {
            let line = line.to_ascii_lowercase();
            let end = html_end(&line)?;
            return (!line[1..].contains(end)).then_some(Open::Html(end));
        }
        None
    }

    /// Whether `line`, `indent` columns into the block's container, is its
    /// last.
    fn ends_at(&self, line: &str, indent: usize) -> bool {
        match self {
            Open::Fence(ch, len) => indent < 4 && fence_closes(line, *ch, *len),
            Open::Math(len) => indent < 4 && fence_closes(line, b'$', *len),
            Open::Html(end) => line.to_ascii_lowercase().contains(end),
        }
    }
}

/// The offsets of the lines of `text` that start a list of another kind
/// than the one before them, whose last item holds a block left open.
///
/// Only what is certain is followed: where a line may go on with a paragraph,
/// or be in HTML that a blank line ends, lines are passed over to the next
/// that starts a block whatever came before. A block that may be open there
/// ends the search, as what follows may be its text.
fn list_breaks(text: &str, options: &ParseOptions) -> Vec<usize> {
    let mut breaks = Vec::new();
    let constructs = &options.constructs;
    // A return alone ends a line too, in text no one writes.
    let returns = text.bytes().filter(|&b| b == b'\r').count();
    if !constructs.list_item
        || constructs.mdx_jsx_flow
        || (returns > 0 && returns != text.matches("\r\n").count())
    {
        return breaks;
    }
    // The items the line before is in, outermost first.
    let mut items: Vec<Item> = Vec::new();
    // The block left open there and the column of its container's content.
    let mut open: Option<(Open, usize)> = None;
    // Whether the line before cannot be a paragraph's.
    let mut apart = true;
    let mut certain = true;
    // Whether the lines may be in HTML that a blank line ends.
    let mut html = false;
    // Whether the line before is an item's marker alone.
    let mut bare = false;
    let mut at = 0;
    if text.starts_with('\u{feff}') {
        at = '\u{feff}'.len_utf8();
    }
    if constructs.frontmatter {
        at += frontmatter(&text[at..]);
    }
    for full in text[at..].split_inclusive('\n') {
        let start = at;
        at += full.len();
        let line = full.trim_end_matches(['\n', '\r']);
        let mut now = Line::new(line, 0);
        let was_bare = std::mem::take(&mut bare);
        if now.rest.is_empty() {
            apart = true;
            html = false;
            // Such an item ends at a blank line.
            if was_bare {
                items.pop();
            }
            continue;
        }
        let mut ended = false;
        if let Some((block, column)) = &open {
            if now.column >= *column {
                if block.ends_at(now.rest, now.column - column) {
                    open = None;
                    apart = true;
                }
                continue;
            }
            open = None;
            ended = true;
        }
        let after = std::mem::replace(&mut apart, false) || ended;
        certain |= after && now.column == 0;
        if !certain && !html && now.column == 0 && Open::new(now.rest, options).is_some() {
            // It ends every paragraph and item.
            items.clear();
            certain = true;
        }
        if certain {
            let kept = items
                .iter()
                .take_while(|item| item.column <= now.column)
                .count();
            let base = kept.checked_sub(1).map_or(0, |i| items[i].column);
            let mut next = now.item(base);
            certain = after
                || match (&next, items.get(kept)) {
                    (Some((item, _)), Some(before)) => {
                        item.interrupts || item.marker == before.marker
                    }
                    (Some((item, _)), None) => item.interrupts,
                    (None, before) => before.is_none(),
                };
            if certain {
                if kept == 0
                    && ended
                    && let (Some((item, _)), Some(before)) = (&next, items.first())
                    && item.marker != before.marker
                    && item.marker != FOOTNOTE
                    && before.marker != FOOTNOTE
                {
                    breaks.push(start);
                }
                items.truncate(kept);
                let mut base = base;
                while let Some((item, content)) = next {
                    base = item.column;
                    now = content;
                    next = now.item(base);
                    items.push(item);
                }
                if now.rest.is_empty() {
                    bare = true;
                    apart = true;
                } else if now.column - base < 4 {
                    // No paragraph goes on after a rule or a heading's `---`.
                    apart = now.is_thematic_break();
                    open = Open::new(now.rest, options).map(|block| (block, base));
                    html = open.is_none() && now.rest.starts_with('<');
                    certain = !html;
                }
                if certain {
                    continue;
                }
            }
            items.clear();
        }
        if open.is_none() && Open::new(strip_containers(line), options).is_some() {
            break;
        }
    }
    breaks
}

/// Where the front matter `text` starts with ends (0 without one, or with
/// one that nothing closes).
fn frontmatter(text: &str) -> usize {
    let mut at = 0;
    let mut fence = None;
    for full in text.split_inclusive(['\n', '\r']) {
        at += full.len();
        let line = full.trim_end_matches([' ', '\t', '\r', '\n']);
        match fence {
            None if matches!(line, "---" | "+++") => fence = Some(line),
            None => return 0,
            Some(fence) if line == fence => return at,
            Some(_) => {}
        }
    }
    0
}

/// The text that ends an HTML block a blank line does not end, starting
/// `line` (lower case), CommonMark's kinds 1 to 5.
pub(crate) fn html_end(line: &str) -> Option<&'static str> {
    for tag in ["script", "pre", "style", "textarea"] {
        if let Some(after) = line[1..].strip_prefix(tag)
            && after
                .chars()
                .next()
                .is_none_or(|c| c == '>' || c.is_whitespace())
        {
            return Some(match tag {
                "script" => "</script>",
                "pre" => "</pre>",
                "style" => "</style>",
                _ => "</textarea>",
            });
        }
    }
    if line.starts_with("<!--") {
        Some("-->")
    } else if line.starts_with("<?") {
        Some("?>")
    } else if line.starts_with("<![cdata[") {
        Some("]]>")
    } else if line[1..].starts_with('!') && line[2..].starts_with(|c: char| c.is_ascii_alphabetic())
    {
        Some(">")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> ParseOptions {
        let mut options = ParseOptions::gfm();
        options.constructs.math_flow = true;
        options
    }

    /// The top-level blocks of `text`: each one's kind and source.
    fn blocks(text: &str) -> Vec<(&'static str, &str)> {
        let root = to_mdast(text, options()).unwrap();
        root.children()
            .unwrap()
            .iter()
            .map(|node| {
                let kind = match node {
                    Node::List(list) if list.ordered => "ordered",
                    Node::List(_) => "bullets",
                    Node::Code(_) => "code",
                    Node::Html(_) => "html",
                    Node::Paragraph(_) => "paragraph",
                    _ => "other",
                };
                let position = node.position().unwrap();
                let start = &position.start;
                assert_eq!(
                    start.line,
                    1 + text[..start.offset].matches('\n').count(),
                    "{text:?}"
                );
                (
                    kind,
                    text[start.offset..position.end.offset].trim_end_matches('\n'),
                )
            })
            .collect()
    }

    /// An item ends the block left open in it: the list after it is one of
    /// its own (`markdown-rs` panics).
    #[test]
    fn a_list_after_an_item_with_an_open_block() {
        for (text, first, second) in [
            ("- <!-- c\n\n1) z", "- <!-- c", "1) z"),
            ("1. <!-- c\n\n- z", "1. <!-- c", "- z"),
            ("- <?\n7. z", "- <?", "7. z"),
            ("- <script>\n1. z", "- <script>", "1. z"),
            ("- ```\n1. a", "- ```", "1. a"),
            ("- $$\n1. a", "- $$", "1. a"),
            ("-\n  ```\n1. a", "-\n  ```", "1. a"),
            (
                "1. a\n\n   ~~~\n   x\n\n- b\n- c",
                "1. a\n\n   ~~~\n   x",
                "- b\n- c",
            ),
            ("- a\n  - ```\n    x\n1. b", "- a\n  - ```\n    x", "1. b"),
            ("-\ta\n\n\t```\n1. b", "-\ta\n\n\t```", "1. b"),
        ] {
            let kinds = if first.starts_with('1') {
                ["ordered", "bullets"]
            } else {
                ["bullets", "ordered"]
            };
            assert_eq!(
                blocks(text),
                [(kinds[0], first), (kinds[1], second)],
                "{text:?}"
            );
        }
        // Text around them, and several of them.
        assert_eq!(
            blocks("p\n\n- ```\n1. a\n   <!-- c\n- b\n\nq"),
            [
                ("paragraph", "p"),
                ("bullets", "- ```"),
                ("ordered", "1. a\n   <!-- c"),
                ("bullets", "- b"),
                ("paragraph", "q"),
            ]
        );
    }

    /// Lines that look like an item but are a block's text start nothing.
    #[test]
    fn no_list_starts_in_a_block() {
        for text in [
            "```\n- ```\n1. a\n```",
            "- a\n  ```\n  1. b\n  ```\n1. c",
            "- <!-- c -->\n1. b",
            "<!--\n- ```\n1. a\n-->",
            "<div>\n```\n\n- ~~~\n1. a",
            "> - ```\n> 1. a",
            "a\n2. b\n   ```\n- z",
            "- a\nlazy\n  ```\n- z",
            "- - -\n  ```\n1. a",
        ] {
            assert!(list_breaks(text, &options()).is_empty(), "{text:?}");
        }
    }

    /// Blocks before that end leave the search going.
    #[test]
    fn a_list_after_other_blocks() {
        for before in [
            "> ```\n> x\n> ```\n\npara\n\n",
            "> - ```\n",
            "[docs](u):\n```\nx\n```\n\n",
            "[^1]: ```\n    x\n\n",
            "[^1]: a\n\n    ```\n    - b\n\n",
            "- a\nlazy\n```\nx\n```\n",
        ] {
            let text = format!("{before}- ```\n1. a");
            assert_eq!(list_breaks(&text, &options()), [text.len() - 4], "{text:?}");
        }
        // No paragraph goes on after a rule or a heading's `---`.
        for before in ["***\n", "Heading\n---\n"] {
            let text = format!("{before}2. ```\n- a");
            assert_eq!(list_breaks(&text, &options()), [text.len() - 3], "{text:?}");
        }
    }

    /// Front matter and a byte-order mark are not Markdown.
    #[test]
    fn what_starts_a_document_is_no_list() {
        let mut options = options();
        let text = "---\na: |\n  - ```\n  1. a\n---\n\n- ```\n1. a";
        options.constructs.frontmatter = true;
        assert_eq!(list_breaks(text, &options), [text.len() - 4]);
        for text in ["\u{feff}```\n- ```\n1. a\n```", "a\r```\n- ```\n1. a\n```"] {
            assert!(list_breaks(text, &options).is_empty(), "{text:?}");
        }
    }

    /// The line that opens front matter nothing closes is a rule or text, and
    /// what follows it is read as in any text (`markdown-rs` panics on it, or
    /// reads its lists and quotes as text).
    #[test]
    fn front_matter_that_nothing_closes() {
        let with = || {
            let mut options = options();
            options.constructs.frontmatter = true;
            options
        };
        for text in [
            "---\n   1. item\n> # Head",
            "---\n\n-",
            "---\n- a\n- b",
            "---\na\n- b\n\n> c",
            "--- \n- ```\n1. a",
            "---\n2. ```\n- a",
            "+++\n- a\n---",
            "---\r\n- a\r\n> b",
            "---\r- a\r> b",
            "\u{feff}---\n- a\n> b",
        ] {
            let read = to_mdast(text, with());
            assert!(read.is_ok(), "{text:?}: {read:?}");
            assert_eq!(read, to_mdast(text, options()), "{text:?}");
        }
        // Closed, it is front matter, however its lines end.
        for text in [
            "---\na: b\n---\n- c",
            "---\n---",
            "---\t\r\na: b\r\n--- \r\n- c",
            "---\ra: b\r---\r- c",
            "\u{feff}---\na: b\n---\n- c",
        ] {
            let root = to_mdast(text, with()).unwrap();
            assert!(
                matches!(root.children().unwrap()[0], Node::Yaml(_)),
                "{text:?}: {root:?}"
            );
        }
    }

    /// What `markdown-rs` still panics on is an error.
    #[test]
    fn a_text_the_parser_fails_on_is_an_error() {
        assert!(to_mdast("- | a |\n  | --- |\n- <", options()).is_err());
    }
}
