#!/usr/bin/env python3
"""Keeps the design pages in step with the code.

design/links.py              lists the pages to read again, and fails when code that a page links to
                             changed, a link is at the wrong line or cannot be read, a linked page
                             or picture is missing, or no page names a code file
design/links.py --release    fails also when a page describes a release that has no tag
design/links.py TAG PAGE...  points a page's links at TAG, once its text was checked against it

A new link is written as [`label`]: crates/path.rs "text on the line" and gets its address here.
"""
import re
import subprocess
import sys
from functools import cache
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
WEB = "https://github.com/kengzzzz/deskshell/blob"
LINK = re.compile(
    rf'^(\[[^\]]+\]: )(?:{re.escape(WEB)}/([^/\s]+)/)?([^#\s]+)(?:#L(\d+))? "(.*)"$', re.M
)
LINE = re.compile(r"^ *\[.*\]:.*$", re.M)
ABOUT = re.compile(r"^Describes (\S+)\. The code is in (.*?)\. \[", re.M)
ITEM = re.compile(
    r"\s*(?:pub(?:\([^)]*\))? )?(?:default |const |async |unsafe |extern \"C\" )*"
    r"(?:(?:fn|struct|enum|union|trait|type|const|static|mod|macro_rules!) \w|impl\b)"
)


def git(*args):
    return subprocess.run(["git", "-C", ROOT, *args], capture_output=True, text=True)


def tagged(tag):
    return git("rev-parse", "-q", "--verify", f"refs/tags/{tag}").returncode == 0


def unescape(text):
    return re.sub(r"\\(.)", r"\1", text)


@cache
def source(tag, path):
    # Before the release commit is tagged, the working tree is what the tag will hold.
    if not tagged(tag):
        return (ROOT / path).read_text() if (ROOT / path).exists() else ""
    return git("show", f"{tag}:{path}").stdout


def listed(page):
    """The files and folders in the line about the code."""
    about = ABOUT.search(page.read_text())
    return re.findall(r"`([^`]+)`", about[2]) if about else []


def broken(page):
    """What the other checks cannot read or find."""
    text = page.read_text()
    lines = LINE.findall(text)
    errors = [f"cannot read the link line {line}" for line in lines if not LINK.fullmatch(line)]
    labels = {line.split("]:")[0].lstrip(" [") for line in lines}
    for full, short in re.findall(r"\]\[([^\]]+)\]|\[(`[^`\n]+`)\](?![(\[])", LINE.sub("", text)):
        if (full or short) not in labels:
            errors.append(f"no link line for {full or short}")
    for path in re.findall(r"\]\((?!https?:)([^)#]+)", text):
        if not (page.parent / path).exists():
            errors.append(f"there is no {path}")
    if page.name != "README.md" and not listed(page):
        errors.append("cannot read the line that starts with Describes")
    for path in listed(page):
        if not (ROOT / path).exists() and not (ROOT / f"{path}.rs").exists():
            errors.append(f"there is no {path}")
    return errors


def pin(tag, page):
    errors = [f"{page.name}: {error}" for error in broken(page)]

    def link(match):
        label, _, path, _, title = match.groups()
        find = unescape(title)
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


def base(tag, page):
    # Before the tag exists, a page was checked when it was last committed.
    if tagged(tag):
        return tag
    if git("status", "--porcelain", "--", page).stdout:
        return None
    return git("log", "-1", "--format=%h", "--", page).stdout.strip() or None


def item(text, path, find):
    """The function, type or constant around the one line that holds `find`, or None without such a line."""
    lines = text.splitlines()
    hits = [n for n, line in enumerate(lines) if find in line]
    if len(hits) != 1:
        return None
    if not path.endswith(".rs"):
        return text
    hit = hits[0]
    while lines[hit].lstrip().startswith("///"):
        hit += 1
    # rustfmt indents all code, so an item ends at the first closing line as deep as its start.
    for start in range(hit, -1, -1):
        if not ITEM.match(lines[start]):
            continue
        deep = lines[start][: len(lines[start]) - len(lines[start].lstrip())]
        end = start
        while end < len(lines) - 1 and not re.match(rf"{deep}(?:\S.*[;}}]$|}})", lines[end]):
            end += 1
        if end >= hit:
            return "\n".join(lines[start : end + 1])
    return lines[hit]


def is_code(path):
    return not re.search(r"(^|/)(tests|examples)(/|\.rs$)|\.(md|toml)$", path)


def named(page):
    """The listed files and folders that exist. A folder stands for its module file too."""
    return [p for path in listed(page) for p in (path, f"{path}.rs") if (ROOT / p).exists()]


def changed(page, release):
    """What fails for a page, and the files with other changes."""
    text = page.read_text()
    links = [
        (tag, path, unescape(title), label[1:-3].strip("`"), int(line or 0))
        for label, tag, path, line, title in LINK.findall(text)
    ]
    about = ABOUT.search(text)
    errors, files = broken(page), set()
    for tag in sorted({link[0] for link in links} | ({about[1]} if about else set())):
        mine = [link for link in links if link[0] == tag]
        if release and not tagged(tag):
            errors.append(f"there is no tag {tag or 'for a new link'}")
        for _, path, title, label, line in mine:
            lines = source(tag, path).splitlines()
            if not (0 < line <= len(lines) and title in lines[line - 1]):
                errors.append(f"{label} is not at line {line} of {path}")
        since = base(tag, page)
        if not since:
            continue
        paths = {link[1] for link in mine} | set(named(page) if about and about[1] == tag else [])
        for path in git("diff", "--name-only", since, "--", *sorted(paths)).stdout.split():
            old = git("show", f"{since}:{path}").stdout
            new = (ROOT / path).read_text() if (ROOT / path).exists() else ""
            labels = [
                label
                for _, at, title, label, _ in mine
                if at == path and (item(new, path, title) or "gone") != item(old, path, title)
            ]
            if labels:
                errors.append(f"{', '.join(labels)} in {path} changed since {since}")
            elif is_code(path):
                files.add(path)
    return errors, sorted(files)


def without_page(pages):
    names = {path for page in pages for path in named(page)}
    names |= {link[2] for page in pages for link in LINK.findall(page.read_text())}
    for path in git("ls-files", "-co", "--exclude-standard", "--", "crates/*.rs").stdout.split():
        if is_code(path) and not path.endswith(("/lib.rs", "/main.rs")):
            if not names & {path, *map(str, Path(path).parents)}:
                yield path


args = sys.argv[1:]
works = git("rev-parse", "--git-dir")
if works.returncode:
    sys.exit(works.stderr)
if len(args) > 1:
    found = [error for page in args[1:] for error in pin(args[0], Path(page))]
    print("\n".join(found) or "all links are up to date")
    sys.exit(bool(found))

pages = sorted(HERE.glob("*.md"))
results = {page.name: changed(page, args == ["--release"]) for page in pages}
wrong = [f"{name}: {error}" for name, (errors, _) in results.items() for error in errors]
wrong += [f"no page names {path}" for path in without_page(pages)]
look = [f"{name}: {', '.join(files)}" for name, (_, files) in results.items() if files]
if look:
    print("Changed beside the linked code, see if the page still holds:", *look, sep="\n  ")
if wrong:
    print("Read these again and correct them:", *wrong, sep="\n  ")
else:
    print("all links are up to date")
sys.exit(bool(wrong))
