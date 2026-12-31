use std::collections::HashMap;

use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, EndTag, StartTag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer, states::RawKind,
};
use markdown::{ParseOptions, mdast::Node, to_mdast};
use ripcord_protocol::LinkPreview;
use serde_json::{Value, json};
use url::Url;

use super::{image_path, web_url};

/// GFM recognises bare URLs and Markdown destinations without picking up
/// code, image sources, or URLs in the label of a link.
pub fn first_link(content: &str) -> Option<String> {
    if !content.contains("://") {
        return None;
    }
    let root = to_mdast(content, &ParseOptions::gfm()).ok()?;
    let mut pending = vec![&root];
    let mut links = Vec::new();
    let mut definitions = HashMap::new();
    while let Some(node) = pending.pop() {
        match node {
            Node::Definition(d) => {
                definitions.entry(&d.identifier).or_insert(&d.url);
            }
            Node::Link(_) | Node::LinkReference(_) => links.push(node),
            _ => {
                if let Some(children) = node.children() {
                    pending.extend(children.iter().rev());
                }
            }
        }
    }
    links.into_iter().find_map(|node| {
        let url = match node {
            Node::Link(link) => {
                // GFM also invents http:// for www.* text. Only fetch explicit links.
                let pos = link.position.as_ref()?;
                let source = content.get(pos.start.offset..pos.end.offset)?;
                if source
                    .get(..4)
                    .is_some_and(|s| s.eq_ignore_ascii_case("www."))
                {
                    return None;
                }
                &link.url
            }
            Node::LinkReference(link) => *definitions.get(&link.identifier)?,
            _ => return None,
        };
        web_url(&Url::parse(url).ok()?).then(|| url.clone())
    })
}

/// Tokenize just the head, without building a tree for untrusted pages.
#[derive(Default)]
struct Head {
    meta: HashMap<String, String>,
    title: String,
    in_title: bool,
}

impl TokenSink for Head {
    type Handle = ();

    fn process_token(&mut self, token: Token, _: u64) -> TokenSinkResult<()> {
        match token {
            TagToken(tag) => match (tag.kind, tag.name.as_ref()) {
                (EndTag, "head") | (StartTag, "body") => return TokenSinkResult::Script(()),
                (StartTag, "script") => return TokenSinkResult::RawData(RawKind::ScriptData),
                (StartTag, "style" | "noscript" | "template") => {
                    return TokenSinkResult::RawData(RawKind::Rawtext);
                }
                (StartTag, "title") => {
                    self.in_title = self.title.trim().is_empty();
                    return TokenSinkResult::RawData(RawKind::Rcdata);
                }
                (EndTag, "title") => self.in_title = false,
                (StartTag, "meta") => {
                    let attr = |name: &str| {
                        tag.attrs
                            .iter()
                            .find(|a| a.name.local.as_ref() == name)
                            .map(|a| a.value.trim())
                            .filter(|v| !v.is_empty())
                    };
                    if let Some(key) = attr("property").or_else(|| attr("name"))
                        && let Some(value) = attr("content")
                    {
                        self.meta
                            .entry(key.to_ascii_lowercase())
                            .or_insert_with(|| value.to_owned());
                    }
                }
                _ => {}
            },
            CharacterTokens(text) if self.in_title => self.title.push_str(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn text(value: &str, limit: usize) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.chars().take(limit).collect())
}

/// Keep the posted URL for navigation, resolving media against the page
/// reached after redirects. Persist absolute URLs, never server signatures.
pub fn metadata(posted: &str, base: &Url, html: &[u8]) -> Option<String> {
    let mut input = BufferQueue::default();
    input.push_back(String::from_utf8_lossy(html).as_ref().into());
    let mut parser = Tokenizer::new(Head::default(), Default::default());
    let _ = parser.feed(&mut input);
    let head = parser.sink;
    let get = |keys: &[&str]| {
        keys.iter()
            .find_map(|&key| head.meta.get(key).map(String::as_str))
    };
    let media = |keys: &[&str]| {
        get(keys)
            .and_then(|s| base.join(s).ok())
            .filter(web_url)
            .map(String::from)
            .into_iter()
            .collect::<Vec<_>>()
    };
    let title = text(
        get(&["og:title", "twitter:title"]).unwrap_or(&head.title),
        256,
    )?;
    Some(json!([{
        "url": posted,
        "title": title,
        "siteName": get(&["og:site_name", "twitter:site"]).and_then(|s| text(s, 128)),
        "description": get(&["og:description", "twitter:description", "description"]).and_then(|s| text(s, 1024)),
        "mediaType": get(&["og:type"]).and_then(|s| text(s, 64)),
        "images": media(&["og:image", "og:image:url", "og:image:secure_url", "twitter:image", "twitter:image:src"]),
        "videos": media(&["og:video", "og:video:url", "og:video:secure_url", "twitter:player"]),
        "favicons": [],
    }]).to_string())
}

/// v2.8 wrote one array slot per URL, including nulls for failed fetches.
pub fn from_metadata(secret: &str, message_id: i64, raw: &str) -> Option<LinkPreview> {
    let entries: Vec<Value> = serde_json::from_str(raw).ok()?;
    entries.iter().find_map(|item| {
        let url = item["url"].as_str()?;
        let base = Url::parse(url).ok().filter(web_url)?;
        let title = text(item["title"].as_str()?, 256)?;
        let image = item["images"].as_array().and_then(|images| {
            images.iter().find_map(|image| {
                let url = base.join(image.as_str()?).ok().filter(web_url)?;
                Some(image_path(secret, message_id, url.as_str()))
            })
        });
        Some(LinkPreview {
            url: url.into(),
            title,
            site_name: item["siteName"].as_str().and_then(|s| text(s, 128)),
            description: item["description"].as_str().and_then(|s| text(s, 1024)),
            image,
            video: item["mediaType"]
                .as_str()
                .is_some_and(|s| s.starts_with("video"))
                || item["videos"].as_array().is_some_and(|v| !v.is_empty()),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signing_key() -> String {
        hex::encode(rand::random::<[u8; 32]>())
    }

    #[test]
    fn picks_the_first_explicit_web_link_outside_code() {
        let message = "<@12> <:wave:2> `https://inline.test`\n```sh\nhttps://block.test\n```\n\
            [https://label.test](https://target.test/a_(b)) https://later.test";
        assert_eq!(
            first_link(message).as_deref(),
            Some("https://target.test/a_(b)")
        );
        assert_eq!(
            first_link("www.site.test 🐈 (http://one.test/a), https://two.test").as_deref(),
            Some("http://one.test/a")
        );
        assert_eq!(
            first_link("[ref][1]\n\n[1]: https://example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            first_link("<https://one.test/a?b=c&d=e>").as_deref(),
            Some("https://one.test/a?b=c&d=e")
        );
        assert_eq!(
            first_link("<@1> <:wave:2> [file](file:///tmp/a) `` `https://a.test` ``"),
            None
        );
        assert_eq!(first_link("~~~\nhttps://a.test"), None);
    }

    #[test]
    fn og_wins_and_relative_images_follow_redirects() {
        let url = Url::parse("https://site.test/final/").unwrap();
        let html = br#"<head><title>Fallback</title><meta name=twitter:title content=Twitter>
            <script>"<meta property='og:title' content='fake'>"</script>
            <META content=' Film &amp; TV ' PROPERTY='og:title'>
            <meta property='og:site_name' content='Example'>
            <meta name='twitter:description' content='today&#39;s highlights'>
            <meta property='og:type' content='video.movie'>
            <meta property='og:image' content='poster.jpg?a=1&amp;b=2'></head>"#;
        let raw = metadata("https://short.test", &url, html).unwrap();
        let stored: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            stored[0]["images"][0],
            "https://site.test/final/poster.jpg?a=1&b=2"
        );
        let card = from_metadata(&signing_key(), 42, &raw).unwrap();
        assert_eq!(card.url, "https://short.test");
        assert_eq!(card.title, "Film & TV");
        assert_eq!(card.site_name.as_deref(), Some("Example"));
        assert_eq!(card.description.as_deref(), Some("today's highlights"));
        assert!(card.video);
    }

    #[test]
    fn requires_a_title_and_falls_back_to_twitter_then_html() {
        let url = Url::parse("https://site.test").unwrap();
        let key = signing_key();
        let card = |html: &[u8]| {
            from_metadata(&key, 42, &metadata(url.as_str(), &url, html)?).map(|p| p.title)
        };
        assert_eq!(
            card(b"<title> A &amp; B </title>").as_deref(),
            Some("A & B")
        );
        assert_eq!(
            card(b"<title>A</title><meta name=twitter:title content=B>").as_deref(),
            Some("B")
        );
        assert_eq!(
            card(b"<meta property=og:title content='  '><title> </title>"),
            None
        );
    }

    #[test]
    fn reads_the_first_titled_legacy_entry() {
        let raw = r#"[null, {"title":null}, {"url":"https://a.test","title":" "},
            {"url":"https://b.test","title":"B","videos":[{}],"images":[null,"/a.jpg"]},
            {"url":"https://c.test","title":"C"}]"#;
        let key = signing_key();
        let card = from_metadata(&key, 42, raw).unwrap();
        assert_eq!(card.title, "B");
        assert!(card.video);
        assert!(
            card.image
                .unwrap()
                .starts_with("/preview-image?url=https%3A%2F%2Fb.test%2Fa.jpg&messageId=42&sig=")
        );
        assert!(from_metadata(&key, 42, "null").is_none());
        assert!(from_metadata(&key, 42, "garbage").is_none());
    }
}
