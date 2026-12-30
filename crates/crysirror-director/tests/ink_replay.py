# SPDX-License-Identifier: MPL-2.0
"""Run D4 shared test scripts and compare both captures with Windows bitmaps."""
import argparse
from pathlib import Path
import tempfile

from PIL import Image, ImageChops
from replay import replay


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("movies", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        for depth in (1, 8):
            for variant in (1, 2):
                path = args.movies / "D4-win" / f"INK{depth}B-{variant}.DIR"
                state = replay(args.player, path, root, [], 150)
                assert state["sprites"] == 19 and state["frame"] == 1 and state["paused"], state
                output = "\n".join(state["put"])
                assert "BUILDBOT:" not in output, output
                for handler in ("UTBeginTest", "UTScreenshot", "UTEndTest", "UTNextTest"):
                    assert handler + "()" in output, output

                captures = list((root / "data").rglob(f"director-*-{path.stem}.png"))
                assert len(captures) == 1, captures
                reference = path.parent / "scrbase" / (path.stem + ".BMP")
                with Image.open(reference) as image:
                    expected = image.convert("RGB")
                for result in (captures[0], root / (path.name + ".png")):
                    with Image.open(result) as image:
                        assert image.size == expected.size == (640, 480)
                        difference = ImageChops.difference(image.convert("RGB"), expected)
                        assert difference.getbbox() is None, (result, difference.getbbox())


if __name__ == "__main__":
    main()
