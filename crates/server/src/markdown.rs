//! Converts message HTML stored by v2.8 into the Markdown the protocol
//! serves (see `ripcord_protocol` messaging docs).
//!
//! v2.8 stored TipTap output run through `sanitize-html`, so rows hold `p`,
//! `br`, `strong`, `em`, `code`, `pre`, `a`, and emoji `span`s with an `img`
//! for custom emoji. Older rows may hold anything, so unknown tags keep their
//! text and `script`-like tags lose it, as the v2.8 renderer does.

/// Resolves a custom emoji from a v2.8 emoji span: its `data-name` and the
/// stored file name in its `img` source. Returns the emoji's id and current
/// name.
pub type EmojiLookup<'a> = &'a dyn Fn(Option<&str>, Option<&str>) -> Option<(i64, String)>;

#[derive(Debug)]
enum Node {
    Text(String),
    Element {
        name: String,
        attrs: Vec<(String, String)>,
        children: Vec<Node>,
    },
}

impl Node {
    fn attr(&self, key: &str) -> Option<&str> {
        match self {
            Node::Element { attrs, .. } => attrs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str()),
            Node::Text(_) => None,
        }
    }
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];
const DROPPED: &[&str] = &[
    "script", "style", "textarea", "option", "noscript", "template",
];
/// Beyond this depth, tags are ignored and only their text kept.
const MAX_DEPTH: usize = 32;

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let entity = rest[1..]
            .find(';')
            .filter(|end| *end <= 10)
            .map(|end| &rest[1..=end]);
        let decoded = entity.and_then(|e| match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => {
                let number = e.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (entity, decoded) {
            (Some(entity), Some(c)) => {
                out.push(c);
                rest = &rest[entity.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// An element still open while parsing: its name, attributes, and children.
type Open = (String, Vec<(String, String)>, Vec<Node>);

/// A tolerant HTML fragment parser: enough for stored message rows.
fn parse(html: &str) -> Vec<Node> {
    // The open elements, innermost last; index 0 is the root.
    let mut stack: Vec<Open> = vec![(String::new(), Vec::new(), Vec::new())];
    let mut rest = html;
    let push_text = |stack: &mut Vec<Open>, text: &str| {
        if !text.is_empty() {
            let children = &mut stack.last_mut().expect("root").2;
            children.push(Node::Text(decode_entities(text)));
        }
    };
    while let Some(lt) = rest.find('<') {
        push_text(&mut stack, &rest[..lt]);
        rest = &rest[lt..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let Some(gt) = tag_end(rest) else {
            push_text(&mut stack, rest);
            rest = "";
            break;
        };
        let tag = &rest[1..gt];
        rest = &rest[gt + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim().to_ascii_lowercase();
            if let Some(open) = stack.iter().rposition(|(n, ..)| *n == name)
                && open > 0
            {
                while stack.len() > open {
                    let (name, attrs, children) = stack.pop().expect("open element");
                    stack.last_mut().expect("root").2.push(Node::Element {
                        name,
                        attrs,
                        children,
                    });
                }
            }
            continue;
        }
        if tag.starts_with('!') || tag.starts_with('?') {
            continue;
        }
        let (name, attrs, self_closing) = parse_tag(tag);
        if name.is_empty() {
            push_text(&mut stack, &format!("<{tag}>"));
            continue;
        }
        if VOID.contains(&name.as_str()) || self_closing || stack.len() > MAX_DEPTH {
            if VOID.contains(&name.as_str()) || self_closing {
                stack.last_mut().expect("root").2.push(Node::Element {
                    name,
                    attrs,
                    children: Vec::new(),
                });
            }
            continue;
        }
        if DROPPED.contains(&name.as_str()) {
            // Skip to the closing tag; the contents are not text.
            let close = format!("</{name}");
            let lower = rest.to_ascii_lowercase();
            rest = match lower.find(&close) {
                Some(at) => {
                    let after = &rest[at..];
                    after.find('>').map_or("", |gt| &after[gt + 1..])
                }
                None => "",
            };
            continue;
        }
        stack.push((name, attrs, Vec::new()));
    }
    push_text(&mut stack, rest);
    while stack.len() > 1 {
        let (name, attrs, children) = stack.pop().expect("open element");
        stack.last_mut().expect("root").2.push(Node::Element {
            name,
            attrs,
            children,
        });
    }
    stack.pop().expect("root").2
}

/// The index of the `>` ending the tag at the start of `s`, skipping quoted
/// attribute values.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn parse_tag(tag: &str) -> (String, Vec<(String, String)>, bool) {
    let self_closing = tag.trim_end().ends_with('/');
    let tag = tag.trim_end().trim_end_matches('/');
    let name_end = tag.find(|c: char| c.is_whitespace()).unwrap_or(tag.len());
    let name = tag[..name_end].to_ascii_lowercase();
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        || !name.starts_with(|c: char| c.is_ascii_alphabetic())
    {
        return (String::new(), Vec::new(), false);
    }
    let mut attrs = Vec::new();
    let mut rest = tag[name_end..].trim_start();
    while !rest.is_empty() {
        let key_end = rest
            .find(|c: char| c == '=' || c.is_whitespace())
            .unwrap_or(rest.len());
        let key = rest[..key_end].to_ascii_lowercase();
        rest = rest[key_end..].trim_start();
        let value = if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let (value, next) = match after.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let body = &after[1..];
                    let end = body.find(q).unwrap_or(body.len());
                    (&body[..end], body.get(end + 1..).unwrap_or(""))
                }
                _ => {
                    let end = after
                        .find(|c: char| c.is_whitespace())
                        .unwrap_or(after.len());
                    (&after[..end], &after[end..])
                }
            };
            rest = next.trim_start();
            decode_entities(value)
        } else {
            String::new()
        };
        if !key.is_empty() {
            attrs.push((key, value));
        }
    }
    (name, attrs, self_closing)
}

/// Converts a stored v2.8 HTML message to Markdown.
pub fn html_to_markdown(html: &str, emoji: EmojiLookup<'_>) -> String {
    let nodes = parse(html);
    let mut blocks = Vec::new();
    let mut inline = String::new();
    render_blocks(&nodes, emoji, &mut blocks, &mut inline);
    flush(&mut blocks, &mut inline);
    blocks.join("\n\n")
}

fn flush(blocks: &mut Vec<String>, inline: &mut String) {
    let paragraph = escape_line_starts(inline.trim_matches(|c: char| c == ' ' || c == '\n'));
    if !paragraph.is_empty() {
        blocks.push(paragraph);
    }
    inline.clear();
}

fn render_blocks(
    nodes: &[Node],
    emoji: EmojiLookup<'_>,
    blocks: &mut Vec<String>,
    inline: &mut String,
) {
    for node in nodes {
        match node {
            Node::Element { name, children, .. } if name == "p" || name == "div" => {
                flush(blocks, inline);
                render_blocks(children, emoji, blocks, inline);
                flush(blocks, inline);
            }
            Node::Element { name, children, .. } if name == "pre" => {
                flush(blocks, inline);
                let mut code = String::new();
                text_content(children, &mut code);
                let code = code.trim_end_matches('\n');
                let fence = "`".repeat(longest_run(code, '`').max(2) + 1);
                blocks.push(format!("{fence}\n{code}\n{fence}"));
            }
            Node::Element { name, children, .. }
                if !is_inline(name)
                    && !(name == "span" && node.attr("data-type") == Some("emoji")) =>
            {
                render_blocks(children, emoji, blocks, inline);
            }
            _ => render_inline(node, emoji, inline),
        }
    }
}

fn is_inline(name: &str) -> bool {
    matches!(
        name,
        "strong" | "b" | "em" | "i" | "code" | "a" | "br" | "img" | "span" | "s" | "u"
    )
}

fn text_content(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Element { name, .. } if name == "br" => out.push('\n'),
            Node::Element { children, .. } => text_content(children, out),
        }
    }
}

fn longest_run(text: &str, c: char) -> usize {
    let (mut longest, mut run) = (0, 0);
    for ch in text.chars() {
        run = if ch == c { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

fn render_children(nodes: &[Node], emoji: EmojiLookup<'_>) -> String {
    let mut out = String::new();
    for node in nodes {
        render_inline(node, emoji, &mut out);
    }
    out
}

/// Wraps `inner` in `marker`, keeping surrounding spaces outside so the
/// emphasis still parses.
fn wrap(inner: &str, marker: &str, out: &mut String) {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        out.push_str(inner);
        return;
    }
    let lead = &inner[..inner.len() - inner.trim_start().len()];
    let trail = &inner[inner.trim_end().len()..];
    out.push_str(lead);
    out.push_str(marker);
    out.push_str(trimmed);
    out.push_str(marker);
    out.push_str(trail);
}

/// The stored file name in a `/public/<name>` URL, if it is one.
fn public_file_name(src: &str) -> Option<&str> {
    let path = src.split(['?', '#']).next()?;
    let (_, name) = path.rsplit_once("/public/")?;
    (!name.is_empty() && !name.contains('/')).then_some(name)
}

fn render_inline(node: &Node, emoji: EmojiLookup<'_>, out: &mut String) {
    let (name, children) = match node {
        Node::Text(text) => {
            out.push_str(&escape_text(text));
            return;
        }
        Node::Element { name, children, .. } => (name.as_str(), children),
    };
    match name {
        "br" => out.push('\n'),
        "strong" | "b" => wrap(&render_children(children, emoji), "**", out),
        "em" | "i" => wrap(&render_children(children, emoji), "*", out),
        "s" => wrap(&render_children(children, emoji), "~~", out),
        "code" | "pre" => {
            let mut code = String::new();
            text_content(children, &mut code);
            let code = code.replace('\n', " ");
            if code.is_empty() {
                return;
            }
            let ticks = "`".repeat(longest_run(&code, '`') + 1);
            let pad = if code.starts_with('`') || code.ends_with('`') {
                " "
            } else {
                ""
            };
            out.push_str(&format!("{ticks}{pad}{code}{pad}{ticks}"));
        }
        "a" => {
            let text = render_children(children, emoji);
            match node.attr("href").filter(|h| !h.is_empty()) {
                None => out.push_str(&text),
                Some(href) => {
                    let mut plain = String::new();
                    text_content(children, &mut plain);
                    if plain == href && !href.contains(['<', '>', ' ']) {
                        out.push_str(&format!("<{href}>"));
                    } else if href.contains([' ', '(', ')', '<', '>']) {
                        let href = href.replace('<', "%3C").replace('>', "%3E");
                        out.push_str(&format!("[{text}](<{href}>)"));
                    } else {
                        out.push_str(&format!("[{text}]({href})"));
                    }
                }
            }
        }
        "span" if node.attr("data-type") == Some("emoji") => {
            let img = children.iter().find_map(|child| match child {
                Node::Element { name, .. } if name == "img" => child.attr("src"),
                _ => None,
            });
            let data_name = node.attr("data-name");
            match img {
                Some(src) => match emoji(data_name, public_file_name(src)) {
                    Some((id, name)) => out.push_str(&format!("<:{name}:{id}>")),
                    None => out.push_str(&format!(":{}:", data_name.unwrap_or("emoji"))),
                },
                // A Unicode emoji: its text is the character.
                None => {
                    let mut text = String::new();
                    text_content(children, &mut text);
                    match (text.trim(), data_name) {
                        ("", Some(name)) => out.push_str(&format!(":{name}:")),
                        (text, _) => out.push_str(text),
                    }
                }
            }
        }
        "img" => {
            let src = node.attr("src").unwrap_or_default();
            let custom = public_file_name(src).and_then(|file| emoji(None, Some(file)));
            match custom {
                Some((id, name)) => out.push_str(&format!("<:{name}:{id}>")),
                None if src.is_empty() => {}
                None => {
                    let alt = escape_text(node.attr("alt").unwrap_or_default());
                    out.push_str(&format!("![{alt}](<{}>)", src.replace('>', "%3E")));
                }
            }
        }
        _ => out.push_str(&render_children(children, emoji)),
    }
}

/// Escapes characters Markdown or the mention and emoji tokens would read,
/// and collapses HTML whitespace.
fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for c in text.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if c == ' ' {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
            continue;
        }
        last_space = false;
        if "\\`*_[]<>~|".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Escapes what would start a heading, list, or quote at a line start.
fn escape_line_starts(paragraph: &str) -> String {
    paragraph
        .split('\n')
        .map(|line| {
            let line = line.trim_start_matches(' ');
            if line.starts_with(['#', '-', '+', '=']) {
                return format!("\\{line}");
            }
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            if digits > 0 && line[digits..].starts_with(['.', ')']) {
                return format!("{}\\{}", &line[..digits], &line[digits..]);
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(name: Option<&str>, file: Option<&str>) -> Option<(i64, String)> {
        match (name, file) {
            (Some("party"), _) | (_, Some("0190-party.png")) => Some((3, "party_time".into())),
            _ => None,
        }
    }

    fn md(html: &str) -> String {
        html_to_markdown(html, &lookup)
    }

    #[test]
    fn converts_the_v28_fixture_rows() {
        assert_eq!(md("<p>Welcome to ripcord!</p>"), "Welcome to ripcord!");
        assert_eq!(
            md("<p>Hello from <strong>v2.8</strong></p>"),
            "Hello from **v2.8**"
        );
        assert_eq!(md("<p>Bob was here</p>"), "Bob was here");
    }

    #[test]
    fn converts_formatting_breaks_and_paragraphs() {
        assert_eq!(
            md("<p>one<br>two</p><p><em>three</em> <code>a*b</code></p>"),
            "one\ntwo\n\n*three* `a*b`"
        );
        assert_eq!(md("<p><strong>bold </strong>text</p>"), "**bold** text");
        assert_eq!(
            md("<pre><code>let x = 1;\nlet y = `2`;\n</code></pre>"),
            "```\nlet x = 1;\nlet y = `2`;\n```"
        );
        assert_eq!(md("<p></p>"), "");
        assert_eq!(md("plain &amp; simple &lt;b&gt;"), "plain & simple \\<b\\>");
    }

    #[test]
    fn escapes_text_that_would_become_markdown() {
        assert_eq!(
            md("<p>*not bold* and [x](y) and &lt;@12&gt;</p>"),
            "\\*not bold\\* and \\[x\\](y) and \\<@12\\>"
        );
        assert_eq!(md("<p># title</p><p>1. item</p>"), "\\# title\n\n1\\. item");
    }

    #[test]
    fn converts_links() {
        assert_eq!(
            md(
                r#"<p><a href="https://a.example/x" target="_blank" rel="noopener">https://a.example/x</a></p>"#
            ),
            "<https://a.example/x>"
        );
        assert_eq!(
            md(r#"<p><a href="https://a.example/(x)">see <strong>this</strong></a></p>"#),
            "[see **this**](<https://a.example/(x)>)"
        );
    }

    #[test]
    fn converts_emoji_by_id_with_the_current_name() {
        assert_eq!(
            md(r#"<p>hi <span data-type="emoji" data-name="smile">😄</span></p>"#),
            "hi 😄"
        );
        assert_eq!(
            md(
                r#"<p><span data-type="emoji" data-name="party"><img src="https://chat.example/public/0190-party.png" draggable="false"></span></p>"#
            ),
            "<:party_time:3>"
        );
        // Found by its file when the name changed.
        assert_eq!(
            md(
                r#"<p><span data-type="emoji" data-name="old"><img src="/public/0190-party.png"></span></p>"#
            ),
            "<:party_time:3>"
        );
        // A deleted emoji keeps its name.
        assert_eq!(
            md(
                r#"<p><span data-type="emoji" data-name="gone"><img src="/public/x.png"></span></p>"#
            ),
            ":gone:"
        );
    }

    #[test]
    fn drops_scripts_and_unwraps_unknown_tags() {
        assert_eq!(
            md(
                "<p>a<script>alert(1)</script><u>b</u><blink>c</blink></p><ul><li><p>d</p></li></ul>"
            ),
            "abc\n\nd"
        );
        assert_eq!(md("<p>unclosed <strong>tag"), "unclosed **tag**");
        assert_eq!(md("a < b"), "a \\< b");
        assert_eq!(
            md(&format!("{}x{}", "<span>".repeat(40), "</span>".repeat(40))),
            "x"
        );
    }
}
