"""Check local links, assets and fragments in the static Pages output."""

from html.parser import HTMLParser
from pathlib import Path
import sys
from urllib.parse import unquote, urljoin, urlsplit


class Page(HTMLParser):
    def __init__(self, file):
        super().__init__()
        self.ids = set()
        self.links = []
        self.feed(file.read_text(encoding="utf-8"))
        self.close()

    def handle_starttag(self, tag, attrs):
        for key, value in attrs:
            if key == "id":
                self.ids.add(value)
            if key in ("href", "src", "poster") and value:
                self.links.append(value)


root = Path(__file__).resolve().parent / "dist"
pages = {file: Page(file) for file in root.rglob("*.html")}
errors = []
if not (root / "pagefind/pagefind.js").is_file():
    errors.append("Missing Pagefind index. Run corepack pnpm run build first.")

for file, page in pages.items():
    route = "/" + file.relative_to(root).as_posix().removesuffix("index.html")
    for link in page.links:
        url = urlsplit(urljoin("https://ripcord.here" + route, link))
        if url.hostname != "ripcord.here":
            continue
        target = root / unquote(url.path).lstrip("/")
        if target.is_dir():
            target /= "index.html"
        elif not target.suffix:
            target = target.with_suffix(".html")
        if not target.is_file():
            errors.append(f"{route}: missing {link}")
        elif url.fragment and target in pages and unquote(url.fragment) not in pages[target].ids:
            errors.append(f"{route}: missing anchor {link}")

if errors:
    sys.exit("\n".join(sorted(set(errors))))
print(f"Checked internal links on {len(pages)} pages")
