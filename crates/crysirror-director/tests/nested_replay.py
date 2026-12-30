# SPDX-License-Identifier: MPL-2.0
"""Exercise the author's D5 switch_movie_test set through the desktop player."""
import argparse
from pathlib import Path
import tempfile

from PIL import Image
from replay import replay


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("movies", type=Path)
    args = parser.parse_args()
    movie = args.movies / "D5-win/switch_movie_test.dir"
    events = []
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        for i, (number, rgb) in enumerate(((1, (0, 0, 255)), (2, (0, 255, 0)), (1, (0, 0, 255)))):
            if i:
                events.append({"frame": 80 * i, "pressed": ["mouse_left"],
                               "pointer": [300, 355 if i == 1 else 340]})
            state = replay(args.player, movie, root, events, 80 * i + 70)
            assert state["child"]["name"].lower() == f"switch_movie_test_movie{number}.dir", state
            with Image.open(root / (movie.name + ".png")) as image:
                assert image.size == (640, 480)
                assert image.convert("RGB").getpixel((320, 240)) == rgb
            print("Child", state["child"]["name"], rgb, flush=True)


if __name__ == "__main__":
    main()
