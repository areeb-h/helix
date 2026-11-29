#!/usr/bin/env python3
"""Every relative link to a `.md` file in docs/ (and the top-level *.md) must resolve.

ADR cross-references rotted silently: an ADR renamed or renumbered left `0021-capabilities.md`
pointing at nothing, and no check read them. This one does, in ~50 ms, so the gate catches a
dead link in the change that makes it. External links (`http:`, `https:`, `mailto:`) and pure
anchors (`#section`) are not checked; a `file.md#anchor` link is checked for the file only.

    python3 scripts/doclinks.py        # exit 1 and one line per broken link
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# [text](target) — the target up to whitespace or `)`; an optional "title" is ignored.
LINK = re.compile(r"\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
FENCE = re.compile(r"^\s*(```|~~~)")


def links(path):
    in_fence = False
    for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if FENCE.match(line):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        # Inline code spans are not links: `[a](b)` inside backticks is an example.
        line = re.sub(r"`[^`]*`", "", line)
        for m in LINK.finditer(line):
            yield n, m.group(1)


def main():
    files = sorted(ROOT.glob("docs/**/*.md")) + sorted(ROOT.glob("*.md"))
    broken = []
    for f in files:
        for n, target in links(f):
            if re.match(r"^[a-zA-Z][a-zA-Z0-9+.-]*:", target) or target.startswith("#"):
                continue
            file_part = target.split("#", 1)[0]
            if not file_part.endswith(".md"):
                continue
            if not (f.parent / file_part).resolve().exists():
                broken.append(f"{f.relative_to(ROOT)}:{n}: {target}")
    for b in broken:
        print(f"broken link: {b}")
    print(f"doclinks: {len(files)} files, {len(broken)} broken .md link(s)")
    return 1 if broken else 0


if __name__ == "__main__":
    sys.exit(main())
