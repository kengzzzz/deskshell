#!/usr/bin/env python3
"""Keeps the code links of the design pages correct.

design/links.py              lists the pages whose linked code changed since they were checked
design/links.py TAG PAGE...  points a page's links at TAG, once its text was checked against it
"""
import html
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
WEB = "https://github.com/kengzzzz/deskshell/blob"
# A new link is written {{path~text on the line~label}} and becomes an <a> here.
NEW = re.compile(r"\{\{([^~{}]+)~(.+?)~([^~{}]+)\}\}")
LINK = re.compile(
    r'<a class="code" href="[^"]*/blob/([^/"]+)/([^"#]+)#L\d+" data-at="[^"]*" data-find="([^"]*)">(.*?)</a>'
)


def git(*args):
    return subprocess.run(["git", "-C", ROOT, *args], capture_output=True, text=True)


def source(tag, path):
    # Before the release commit is tagged, the working tree is what the tag will hold.
    if git("rev-parse", "-q", "--verify", f"refs/tags/{tag}").returncode:
        return (ROOT / path).read_text()
    shown = git("show", f"{tag}:{path}")
    return shown.stdout if shown.returncode == 0 else ""


def breakable(label):
    return re.sub(r"(::|_|/)", r"\1<wbr>", html.escape(label))


def pin(tag, page):
    errors = []

    def link(path, find, label):
        lines = source(tag, path).splitlines()
        hits = [number for number, line in enumerate(lines, 1) if find in line]
        if len(hits) != 1:
            errors.append(f"{page.name}: {len(hits)} lines of {path} hold {find!r}")
            return ""
        at = f"{Path(path).name}:{hits[0]}"
        return (
            f'<a class="code" href="{WEB}/{tag}/{path}#L{hits[0]}" data-at="{at}" '
            f'data-find="{html.escape(find)}">{label}</a>'
        )

    text = page.read_text()
    text = LINK.sub(lambda m: link(m[2], html.unescape(m[3]), m[4]), text)
    text = NEW.sub(lambda m: link(m[1], m[2], breakable(m[3])), text)
    text = re.sub(r'(<span id="tag">)[^<]*', rf"\g<1>{tag}", text)
    if not errors:
        page.write_text(text)
    return errors


def changed(page):
    links = LINK.findall(page.read_text())
    for tag in sorted({link[0] for link in links}):
        if git("rev-parse", "-q", "--verify", f"refs/tags/{tag}").returncode:
            yield f"{page.name}: {tag} is not tagged yet"
            continue
        files = sorted({link[1] for link in links if link[0] == tag})
        for path in git("diff", "--name-only", tag, "--", *files).stdout.split():
            yield f"{page.name}: {path} changed since {tag}"


if len(sys.argv) > 2:
    found = [error for page in sys.argv[2:] for error in pin(sys.argv[1], Path(page))]
else:
    found = [line for page in sorted(HERE.glob("*.html")) for line in changed(page)]
print("\n".join(found) or "all links are up to date")
sys.exit(bool(found))
