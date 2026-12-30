# CMVS / CVNS

[Game compatibility](../../wiki/engines/cmvs.md) · Adapter ID: `cmvs`

## Known gaps

- **X64 dispatch.** Recover and implement every unresolved instruction, operand form, syscall, subselector, error and wait for this profile. The inventory retains the current branch-specific gaps, including image/draw state, native saves and the previously connected syscall paths with open behavior.
- **20211007 profile.** Dispatch reports unsupported for `0x2002` (the CMainFrameWnd counter and latch are recovered, while their host scheduling is unresolved) and, in the 2016 profile only, the render targets `0x2300`/`0x2301` with the draw groups 8 and 9 and record +6200 (`0x202b`) that sample them. The 2016 registration checks `0x22c0`/`0x22c1` report unregistered: they validate a machine-bound `comap.dat` this host cannot reproduce.
- **20040515 profile.** Review the script members that fail a linear scan and check the remaining instruction, expression and resource variants against the 2004 ABI. Verify the remaining story routes.
- **20221105 profile.** The VM reuses the reviewed 2021 dispatch table. Audit every selector this build actually executes and close the same 2021 gaps against this executable.
- **Software playback clock.** Match the original playback cursor observation, including the first-buffer gate, accumulated buffer count and the half-block lead in `0x1400877b0`. The shared mixer reports elapsed output frames since activation.
- **20070119 profile.** Connected the startup executable, PS2A loader, CPZ3 resource reader and profile-specific no-effect dispatch. The original installation renders its disc-check dialog.
