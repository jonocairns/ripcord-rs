#!/usr/bin/env python3
"""Rules about text that no compiler checks. Run from the repo root.

- Relative links and heading anchors in Markdown resolve, and every docs/ or
  scripts/ path named in Markdown or code exists.
- iOS views take fixed colours from RipcordTheme.swift. The desktop's guard is
  crates/desktop/tests/theme.rs.
"""

import re
import subprocess
import sys
from pathlib import Path

tracked = subprocess.run(
    ["git", "ls-files", "--cached", "--others", "--exclude-standard"],
    check=True, capture_output=True, text=True,
).stdout.splitlines()
tracked = [path for path in tracked if Path(path).is_file()]
errors = []


def prose(path):
    return re.sub(r"```.*?```", "", Path(path).read_text(), flags=re.S)


def anchors(path):
    slugs = set()
    for heading in re.findall(r"^#+ (.+)$", prose(path), re.M):
        heading = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading.strip())
        slugs.add(re.sub(r"[^\w\- ]", "", heading.lower()).replace(" ", "-"))
    return slugs


for file in tracked:
    if file.endswith(".md"):
        for link in re.findall(r"\]\(([^)\s]+)\)", prose(file)):
            # Any scheme, such as https: or the mention: tokens the spike describes.
            if re.match(r"[a-z]+:", link):
                continue
            target, _, anchor = link.partition("#")
            path = Path(file).parent / target if target else Path(file)
            if not path.exists():
                errors.append(f"{file}: dead link {link}")
            elif anchor and path.suffix == ".md" and anchor not in anchors(path):
                errors.append(f"{file}: no heading for {link}")

    # The inventory lists the old app's own docs, and the test makes paths up.
    if file.endswith((".md", ".rs", ".sh", ".yml", ".swift")) and file not in (
        "docs/feature-inventory.md",
        "scripts/suites-test.sh",
    ):
        for path in re.findall(r"(?<![\w./-])((?:docs|scripts)/[\w./-]+\.\w+)", Path(file).read_text()):
            if not Path(path).exists():
                errors.append(f"{file}: names {path}, which does not exist")

    if file.startswith("ios/Ripcord/") and file.endswith(".swift") and not file.endswith("/RipcordTheme.swift"):
        names = "red|blue|green|yellow|orange|purple|pink|white|black|gray"
        fixed = rf"\bColor\((red|hue|white|\.sRGB)|UIColor\(|Color\.({names})\b|(foregroundStyle|background|tint|fill)\(\.({names})\b"
        for number, line in enumerate(Path(file).read_text().splitlines(), 1):
            if re.search(fixed, line.split("//")[0]):
                errors.append(f"{file}:{number}: take the colour from RipcordTheme.swift: {line.strip()}")

if errors:
    sys.exit("\n".join(errors))
