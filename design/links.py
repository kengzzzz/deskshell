#!/usr/bin/env python3
"""Keeps the code links at the end of each design page correct.

design/links.py              lists the pages whose linked code changed since they were checked
design/links.py TAG PAGE...  points a page's links at TAG, once its text was checked against it

A new link is written as [`label`]: crates/path.rs "text on the line" and gets its address here.
"""
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
WEB = "https://github.com/kengzzzz/deskshell/blob"
LINK = re.compile(
    rf'^(\[[^\]]+\]: )(?:{re.escape(WEB)}/([^/\s]+)/)?([^#\s]+)(?:#L\d+)? "(.*)"$', re.M
)


def git(*args):
    return subprocess.run(["git", "-C", ROOT, *args], capture_output=True, text=True)


def tagged(tag):
    return git("rev-parse", "-q", "--verify", f"refs/tags/{tag}").returncode == 0


def source(tag, path):
    # Before the release commit is tagged, the working tree is what the tag will hold.
    if not tagged(tag):
        return (ROOT / path).read_text()
    return git("show", f"{tag}:{path}").stdout


def pin(tag, page):
    errors = []

    def link(match):
        label, _, path, title = match.groups()
        find = re.sub(r"\\(.)", r"\1", title)
        hits = [n for n, line in enumerate(source(tag, path).splitlines(), 1) if find in line]
        if len(hits) != 1:
            errors.append(f"{page.name}: {len(hits)} lines of {path} hold {find!r}")
            return match[0]
        return f'{label}{WEB}/{tag}/{path}#L{hits[0]} "{title}"'

    text = LINK.sub(link, page.read_text())
    text = re.sub(r"^Describes \S+\. ", f"Describes {tag}. ", text, flags=re.M)
    if not errors:
        page.write_text(text)
    return errors


def changed(page):
    links = {(tag, path) for _, tag, path, _ in LINK.findall(page.read_text())}
    for tag in sorted({tag for tag, _ in links}):
        if not tagged(tag):
            yield f"{page.name}: {tag or 'a new link'} is not tagged yet"
            continue
        files = sorted(path for at, path in links if at == tag)
        for path in git("diff", "--name-only", tag, "--", *files).stdout.split():
            yield f"{page.name}: {path} changed since {tag}"


if len(sys.argv) > 2:
    found = [error for page in sys.argv[2:] for error in pin(sys.argv[1], Path(page))]
else:
    found = [line for page in sorted(HERE.glob("*.md")) for line in changed(page)]
print("\n".join(found) or "all links are up to date")
sys.exit(bool(found))
