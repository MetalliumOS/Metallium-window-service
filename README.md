# Metallium-window-service

> Part of Metallium-OS. Licensed Apache-2.0 OR MIT. **Local repository so far: no GitHub repository exists yet.**

The window protocol, the compositor core and the client library of Metallium-OS: what sits between the apps and the screen, with liquid glass built in.

| Crate | What it is | State |
|---|---|---|
| `metallium-window-proto` | The protocol: requests (3-word calls), events (a ring in a shared session page, no endpoint per client), window kinds (app, popup, overlay, wallpaper), glass specs. No `unsafe`, no system calls. | 8 tests |
| `metallium-window-service` | The compositor core, with no system calls: clients and windows, layers (wallpaper, the one app on top, popups, overlays), command-list windows (`metallium-draw`), glass regions (`metallium-glass`) applied to what is composed below, input routing with capture and focus, damage. A partial redraw gives exactly the pixels of a full one (random scenes, 60 rounds). | 10 tests, incl. 20 000 random requests that never panic |
| `metallium-window-service-os` | The service on Metallium-OS: session pages as shared memory (given to the program's task at HELLO), the display endpoint, input (mouse, keys, touch), the display driver through `metallium-surface` (flush, async flush with a fence, flip between two buffers), dead programs' windows dropped. | runs in QEMU |
| `metallium-desktop-boot` | The desktop contract (`metallium_desktop_run`): `make run-window DESKTOP=<this repository>`. | runs in QEMU |
| `metallium-window` | The program side: `Connection` over a `Transport`; with the `os` feature, `OsTransport` and `ctx.window()` for SDK applications (async `next_event`). | 5 tests against the real service; `os` feature compiles for `aarch64-unknown-none-softfloat` |

**`os/`** has the programs, split as on Android and HarmonyOS:
- `systemui` (`role = desktop`, a shell client): the status bar and the **shade** that is pulled down from it (quick tiles and the notifications the program manager keeps, read from the notification board). Its windows are overlays, above everything. While the shade moves it is drawn with a plain translucent fill; the glass comes on when it comes to rest.
- `home` (`role = launcher`): the photo wallpaper, a clock widget, an icon grid and a dock, the widget and the dock made of glass. Its windows are `Kind::Wallpaper` and the new `Kind::Home`, which sit above the wallpaper and below the apps and are shown only while no app is. The icons only react to touch so far: starting apps needs the program list and intents.

The roles: the program manager tells the compositor which program is which (`MGR_SET_SHELL`: 1 the desktop, 2 the launcher). A launcher may have wallpaper and home windows, not bars or menus; the desktop may have every kind.

Not done: the phone (nothing here has run on it yet), touch tested only as far as the code, a keyboard, pixel buffers for programs that draw their own pixels (games, video), an `ImageId` store (lists carry no images in version 1), animation of window changes.

Run it: `make run-window DESKTOP=../Metallium-window-service FP_DESKTOP_PROGRAMS=` in Metallium-kernel (with `GREETER=../Metallium-greeter` and a build-time `METALLIUM_AUTOLOGIN` for a throwaway QEMU account).

`cargo test`. For `--features os`: `RUSTFLAGS='--cfg getrandom_backend="custom"' cargo check -p metallium-window --features os --target aarch64-unknown-none-softfloat` (needs `Metallium-kernel` next to this repository).
