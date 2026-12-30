"""Refresh compatibility tables without a network connection or a live VNDB dump."""
from collections import defaultdict
from pathlib import Path
from tempfile import TemporaryDirectory
import re
import unittest
from unittest.mock import patch

from tools import update_vndb_wiki as wiki


def page(*rows):
    return "\n".join(("# Example", "", wiki.HEADER, *rows, "", "## References",
                      "", "[Guide](../README.md)", ""))


class GameCatalogTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for key, value in (("WIKI", self.root), ("PAGE_SIZE", 2)):
            patcher = patch.object(wiki, key, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.titles = {f"v{i}": f"Game {i}" for i in range(1, 8)}
        self.games = defaultdict(set, {"Yuka System": set(self.titles)})

    def refresh(self, text, slug="yuka"):
        files = {}
        wiki.render(slug, text, self.games, self.titles, files)
        return files

    def test_editions_and_unlinked_games_survive_a_title_change(self):
        self.games.clear()
        files = self.refresh(page(
            "| [Old](https://vndb.org/v1) (2008) | 🟢 Playable |",
            "| [Old](https://vndb.org/v1) (2010) | ⚪ Unknown |",
            "| Demo | 🟡 In-game |",
        ))
        result = files[wiki.page_for("yuka")]
        self.assertEqual(result.count("[Game 1]"), 2)
        self.assertIn("(2008) | 🟢 Playable", result)
        self.assertIn("(2010) | ⚪ Unknown", result)
        self.assertIn("| Demo | 🟡 In-game |", result)
        self.assertEqual(files, self.refresh(result))

    def test_editing_a_numbered_page_promotes_only_that_game(self):
        files = self.refresh(page())
        main = wiki.page_for("yuka")
        for path, text in files.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf8")
        self.assertEqual(files, self.refresh(files[main]))
        part = self.root / "games/yuka/02.md"
        part.write_text(files[part].replace("⚪ Unknown", "🟢 Playable", 1), encoding="utf8")
        updated = self.refresh(files[main])
        self.assertIn("v5) | 🟢 Playable", updated[main])
        self.assertEqual(updated[main].count("[Browse "), 1)
        self.assertEqual("".join(updated.values()).count("vndb.org/"), 7)
        self.assertNotIn("🟢 Playable", updated[part])

    def test_one_vn_can_have_two_engines_and_distinct_ratings(self):
        self.games["Tmr-Hiro ADV System"].add("v1")
        other = self.refresh(page(), "tmrhiro")[wiki.page_for("tmrhiro")]
        self.assertIn("v1) | ⚪ Unknown", other)
        self.games["Yuka System"] = {"v1"}
        original = self.refresh(page("| [Old](https://vndb.org/v1) | 🟢 Playable |"))
        self.assertIn("v1) | 🟢 Playable", original[wiki.page_for("yuka")])

    def test_invalid_edits_fail_before_rewriting(self):
        with self.assertRaisesRegex(ValueError, "Conflicting"):
            self.refresh(page("| [A](https://vndb.org/v1) | 🟢 Playable |",
                              "| [B](https://vndb.org/v1) | ⚪ Unknown |"))
        with self.assertRaisesRegex(ValueError, "Invalid compatibility"):
            self.refresh(page("| Demo | Story |"))
        with self.assertRaisesRegex(ValueError, "Check v999"):
            self.refresh(page("| [Gone](https://vndb.org/v999) | ⚪ Unknown |"))

    def test_table_and_markdown_escaping(self):
        self.titles["v1"] = "A|B [C] <script> @example"
        self.games["Yuka System"] = {"v1"}
        result = self.refresh(page())[wiki.page_for("yuka")]
        self.assertIn("A&#124;B &#91;C&#93; &lt;script&gt; &#64;example", result)
        self.assertEqual(result, self.refresh(result)[wiki.page_for("yuka")])


class PublishedCatalogTests(unittest.TestCase):
    def test_indexes_cover_every_engine_once(self):
        engines = sorted(p.stem for p in (wiki.WIKI / "engines").glob("*.md"))
        self.assertNotIn("crysirror-script-v1", engines)
        self.assertTrue(set(wiki.ENGINES) - {"rpg-maker"} <= set(engines))
        for root in (wiki.WIKI, wiki.WIKI.parents[1]):
            index = (root / "README.md").read_text(encoding="utf8")
            links = re.findall(r"\]\((?:docs/wiki/)?engines/([\w-]+)\.md\)", index)
            self.assertEqual(sorted(links), engines, root)

    def test_all_catalog_pages_are_reachable_and_have_valid_rows(self):
        pending = [wiki.WIKI / "README.md"]
        visited = set()
        while pending:
            path = pending.pop()
            if path in visited:
                continue
            visited.add(path)
            text = path.read_text(encoding="utf8")
            if path.parent != wiki.WIKI:
                table = text.split(wiki.HEADER, 1)[1].strip().split("\n\n", 1)[0]
                self.assertTrue(list(wiki.read_rows(table)), path)
            for link in re.findall(r"\]\(([^#\s)]+)", text):
                if "://" in link:
                    continue
                dest = (path.parent / link).resolve()
                self.assertTrue(dest.exists(), f"{path}: {link}")
                if wiki.WIKI in dest.parents and dest.suffix == ".md":
                    pending.append(dest)
        self.assertEqual(visited, set(wiki.WIKI.rglob("*.md")))


if __name__ == "__main__":
    unittest.main()
