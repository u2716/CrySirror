#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Run shadow and depth API tests against one external player assembly set."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="crysirror-unity libtest executable")
    parser.add_argument("version", help="Unity version of this Managed directory")
    parser.add_argument("managed", type=Path)
    parser.add_argument("--hdrp-data", type=Path, help="external player _Data with HDRP MSAA resolve kernels")
    args = parser.parse_args()
    directory = args.managed.resolve(strict=True)
    module = directory / "UnityEngine.CoreModule.dll"
    tests = ["commandbuffer::shadow_tests::installed_command_buffer_shadow_sampling_mode_blit_and_restore"]
    if module.is_file():
        # Select the candidate harness by metadata name. The harness then
        # resolves and invokes the concrete method signatures in the CLR.
        prefix = "compute::execute::comparison_tests::"
        global_view = "graphics::offscreen::multisample_tests::global::"
        if b"RenderTextureSubElement\0" in module.read_bytes():
            tests.extend([
                prefix + "installed_compute_comparison_depth_set_texture_dispatch_readback",
                global_view + "installed_multisample_global_depth_rebind_and_release",
            ])
        else:
            tests.extend([
                prefix + "installed_compute_comparison_legacy_depth_set_texture_dispatch_readback",
                global_view + "installed_legacy_global_default_depth_shadow_and_color",
            ])
    elif not (args.version.startswith("5.") and (directory / "UnityEngine.dll").is_file()):
        parser.error("expected a modular player or a Unity 5.x Managed directory")
    if args.hdrp_data:
        tests.append("compute::kernel::ms_stencil::installed_hdrp_msaa_stencil_resolve_only")
    with tempfile.TemporaryDirectory(prefix="unity-depth-") as state:
        env = dict(os.environ, UNITY_FRAMEWORK_DIR=str(directory),
                   UNITY_FRAMEWORK_VERSION=args.version, UNITY_QA_STATE=state)
        if args.hdrp_data:
            env["UNITY_DATA"] = str(args.hdrp_data.resolve(strict=True))
        command = [args.binary.resolve(strict=True), "--ignored", "--exact",
                   "--test-threads=1", "--nocapture", *("native::bind::" + name for name in tests)]
        result = subprocess.run(command, env=env, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if result.returncode or f"test result: ok. {len(tests)} passed;" not in result.stdout:
        raise SystemExit(result.stdout)
    print(args.version, len(tests), "passed")


if __name__ == "__main__":
    main()
