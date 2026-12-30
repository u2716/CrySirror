#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Exercise Animator root motion against an external Unity Managed directory."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="crysirror-unity libtest executable")
    parser.add_argument("version", help="Unity player version, e.g. 2019.4.9f1")
    parser.add_argument("managed", type=Path, help="directory containing CoreModule and AnimationModule")
    parser.add_argument("--navigation", action="store_true",
                        help="also exercise a detached agent (requires AIModule, IAnimationJob and mcs)")
    args = parser.parse_args()
    tests = [
        "installed_animator_motion_delta_and_application",
        "installed_animator_set_target_root_samples_world_pose",
        "installed_animator_match_target_root_weights_and_interrupts",
    ]
    # The six-argument public entry remains present after Unity introduced
    # the seven-argument overload. Exercise both contracts on newer players.
    if int(args.version.split(".")[0]) >= 2020:
        tests.append("installed_animator_match_target_root_complete_on_exit")
    if args.navigation:
        tests.append("installed_detached_agent_and_animator_move_share_two_player_frames")
    with tempfile.TemporaryDirectory(prefix="unity-animator-") as state:
        env = dict(os.environ, UNITY_FRAMEWORK_DIR=str(args.managed.resolve()),
                   UNITY_FRAMEWORK_VERSION=args.version, UNITY_QA_STATE=state)
        result = subprocess.run(
            [args.binary.resolve(), "--ignored", "--test-threads=1", "--nocapture", *tests],
            env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
    if result.returncode or f"test result: ok. {len(tests)} passed;" not in result.stdout:
        raise SystemExit(result.stdout)
    print(args.version, len(tests), "passed")


if __name__ == "__main__":
    main()
