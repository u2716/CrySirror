# ADR 0108 — Present engine-requested native UI by platform

**Accepted.** This decision applies to both integration modes in
[ADR 0102](0102-engine-adoption-and-runtime-integration.md).

## Scope

When an engine calls a native UI API to open settings, a confirmation
dialog or an auxiliary panel, the host presents that request according to
the platform. The original request determines the presentation. A settings
page drawn by the game itself stays on the game canvas on every platform
under [ADR 0103](0103-game-space-ui.md).

For example, a System button drawn in the dialogue frame stays in that
frame. If pressing it invokes a native settings dialog, the following
rules apply to the dialog.

## Decision

| Platform | Presentation of a native UI request |
| --- | --- |
| Windows, macOS, Linux | Open a normal OS window or dialog through the desktop host. It has its own focus, close handling and display scaling. Keep the game canvas free of simulated desktop windows. |
| Mobile | Use CrySirror's built-in UI in the game view with touch controls, safe insets and text input where needed. |
| PS Vita, Switch | Use CrySirror's built-in UI in the game view with controller focus, confirm and cancel. All actions must be accessible without touch. |

The desktop host owns window creation and event routing through its existing
winit event loop. A host may share control logic and rendering across
platforms. Desktop presentation still requires a real window. No adapter
starts a second event loop or assumes a Win32 window handle.

## Interaction contract

The engine defines the settings, initial values, changes, callbacks,
modality and close result. The host routes input to the owning window.
A modal request suspends the appropriate game interaction while the host
continues processing events. A modeless request preserves interaction with
other eligible windows.

Return each completion once, including a close through the OS window frame.
Restore focus to the previous valid target and consume the dismissing input
so it cannot also advance the game. A desktop host that cannot open the
requested window reports the failure. An in-game overlay does not satisfy
that desktop request.
