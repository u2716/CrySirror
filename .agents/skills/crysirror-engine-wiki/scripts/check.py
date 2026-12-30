# SPDX-License-Identifier: MPL-2.0
"""Check the player-facing Engine Wiki layout without editing any page."""
import argparse
import re
from pathlib import Path

HEADINGS = ["## Engine detection", "## Game compatibility", "## References"]
RATINGS = ("🟢 Playable", "🟡 In-game", "⚪ Unknown")
HEADER = "| Game and edition | Status |"
RULE = "| --- | --- |"


def check(text):
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    if not lines or not re.fullmatch(r"# \S.*", lines[0]) or lines[1:2] != HEADINGS[:1]:
        return "Start with the engine name and Engine detection."
    if [s for s in lines[1:] if s.startswith("#")] != HEADINGS:
        return "Use the three required headings in the template order."
    table = lines.index(HEADINGS[1])
    refs = lines.index(HEADINGS[2])
    detection = lines[2:table]
    if not detection or any(s.startswith(("|", "- ", "~~~", "```")) for s in detection):
        return "Describe detection in plain prose."
    legend = " ".join(RATINGS)
    if " ".join(lines[table + 1].split()) != legend:
        return "Use the compatibility legend from the template."
    if lines[table + 2:table + 4] != [HEADER, RULE]:
        return f"Use exactly {HEADER}"
    for row in lines[table + 4:refs]:
        cells = [s.strip() for s in re.split(r"(?<!\\)\|", row)]
        if len(cells) != 4 or cells[0] or cells[-1] or not cells[1]:
            return f"Expected two table cells in {row}"
        game, rating = cells[1:3]
        if rating not in RATINGS:
            return f"Invalid rating for {game}."
        if re.search(r"[\u3040-\u30ff\u3400-\u9fff\uac00-\ud7af]", game):
            return f"Use an English or romanized title for {game}."
        if "[" in game and not re.fullmatch(r"\[[^]]+\]\(https://vndb\.org/v[1-9]\d*\)(?: .+)?", game):
            return f"Link only the game title to its VNDB entry in {game}."
    links = lines[refs + 1:]
    if not links or any(not re.fullmatch(r"(?:- )?\[[^]]+\]\(\S+\)", s) for s in links):
        return "Use one Markdown link per line under References."


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pages", type=Path, nargs="+")
    failed = False
    for path in parser.parse_args().pages:
        try:
            error = check(path.read_text(encoding="utf-8"))
        except (OSError, UnicodeError) as exc:
            error = str(exc)
        if error:
            print(f"{path}: {error}")
            failed = True
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
