# Metallium-window-service

> Part of [MetalliumOS](https://github.com/MetalliumOS). Licensed Apache-2.0 OR MIT.

The window protocol, the compositor core and the client library of MetalliumOS: what sits between the apps and the screen, with blur and glass built in. It runs on QEMU and on the OnePlus 6T ([Metallium-fajita](https://github.com/MetalliumOS/Metallium-fajita)), where the GPU does the heavy drawing.

| Crate | What it is | State |
|---|---|---|
| `metallium-window-proto` | The protocol: requests (3-word calls), events (a ring in a shared session page, no endpoint per client), window kinds (app, popup, overlay, wallpaper), glass specs. No `unsafe`, no system calls. | 8 tests |
| `metallium-window-service` | The compositor core, with no system calls: clients and windows, layers (wallpaper, the one app on top, popups, overlays), command-list windows (`metallium-draw`), input routing with capture and focus. Each window is a picture drawn again only where it changed, and every frame is a **scene** the GPU draws from the pictures: per window its glass panes (a blur of what is drawn under them) and its picture, only the 64-pixel tiles that have something in them (see `docs/gpu-compositor.md`). `SoftScene` draws the same scenes on the CPU (`metallium-glass` for the panes), for QEMU and as the fallback. | 16 tests, incl. 20 000 random requests that never panic, the pager and the glass |
| `metallium-window-service-os` | The service on MetalliumOS: session pages as shared memory (given to the program's task at HELLO), the display endpoint, input (mouse, keys, touch), the display driver through `metallium-surface` (flush, async flush with a fence, flip between two buffers), the scenes drawn by the GPU when the display driver keeps pictures (`GPU_PICTURE`, `GPU_SCENE` in Metallium-fajita's driver) and by the CPU otherwise, dead programs' windows dropped. | runs in QEMU and on the phone |
| `metallium-desktop-boot` | The desktop contract (`metallium_desktop_run`): `make run-window DESKTOP=<this repository>`. | runs in QEMU and on the phone |
| `metallium-window` | The program side: `Connection` over a `Transport`; with the `os` feature, `OsTransport` and `ctx.window()` for SDK applications (async `next_event`). | 5 tests against the real service; `os` feature compiles for `aarch64-unknown-none-softfloat` |

**`os/`** has the programs, split as on Android and HarmonyOS:
- `systemui` (`role = desktop`, a shell client): the status bar and the **shade** that is pulled down from it (quick tiles and the notifications the program manager keeps, read from the notification board). Its windows are overlays, above everything. The shade's picture is drawn once per pull (a window with a rectangle of its own, `SET_LAYER`) and only how much of it shows changes while it moves, its glass blurring what is under it in every frame; its lower edge is rounded until it reaches the bottom of the screen (`SET_LAYER`'s radius).
- `home` (`role = launcher`): the photo wallpaper, a clock widget, the dock and three **home pages** you swipe between, each an icon grid with its own blur cards. A swipe up opens the **app drawer**, a glass card over the home. Its windows are `Kind::Wallpaper` and `Kind::Home`, which sit above the wallpaper and below the apps and are shown only while no app is. The icons only react to touch so far: starting apps needs the program list and intents.

**Arranging the home screen.** A long press (half a second, the finger moving less than 24 px) on empty space opens a glass menu (New folder, Reset layout). A long press on an icon lifts it: drop it on a free place to move it, on another app to make a folder, on a folder to add it, on another icon to swap, or on the Remove bar at the top to take it off the home screen (it stays in the drawer). Held at the left or right edge, the icon carries on to the next page. A card (clock, weather, ...) is lifted the same way: it follows the finger, a faint pane shows the row of the icon grid it will land on (the nearest free one), it can be carried to another page, and the Remove bar takes it away. The icon grid has the same place on every page that has one, with its rows close together. The **dock** is a row of four pinned apps at the bottom (Phone, Messages, Browser and Camera at first), with nothing behind them: it stays while the pages slide, and icons are carried between it and the pages (or made into folders there) the same way. There are no page dots. The **app drawer** is pulled up by a swipe up that starts in the lower half of the screen, the dock included. It is a rounded glass card with a gap round it that rises from below the screen (`SET_LAYER`'s slide option: the card's picture moves with it and its glass blurs what is behind it wherever it is, in every frame) and is closed by pulling it down or touching outside it. A tap on a folder opens it. Only one finger is heard at a time. The layout is kept in `/data/home-layout`. Not yet: renaming folders, resizing cards.

**How the pages move.** A page is a pager window (`SET_PAGE`, `SHIFT_PAGE`) with its picture on the GPU (drawn over black and over white, which gives each pixel's alpha): while the pages slide, only where the scene puts each picture changes, so a frame is a few GPU draws and no CPU drawing. At rest only the page shown is drawn. Input is read with a 2 ms budget per frame so drawing never waits for the finger.

**Debugging builds.** `METALLIUM_SCREEN_DEBUG=1` at build time adds screenshots, recordings and a per-finger timing line to the service (for the phone's `scripts/phone-ctl.py` and `phone-shot.py` in Metallium-fajita); never share such an image. `METALLIUM_AUTOLOGIN=<user>:<passphrase>` puts a passphrase into the image for a throwaway account: never push or share one.

The roles: the program manager tells the compositor which program is which (`MGR_SET_SHELL`: 1 the desktop, 2 the launcher). A launcher may have wallpaper and home windows, not bars or menus; the desktop may have every kind.

Not done: starting apps from the icons and the dock, a keyboard, pixel buffers for programs that draw their own pixels (games, video), an `ImageId` store (lists carry no images in version 1), animation of window changes.

Run it: `make run-window DESKTOP=../Metallium-window-service` in Metallium-kernel (with `GREETER=../Metallium-greeter` and a build-time `METALLIUM_AUTOLOGIN` for a throwaway QEMU account).

`cargo test`. For `--features os`: `RUSTFLAGS='--cfg getrandom_backend="custom"' cargo check -p metallium-window --features os --target aarch64-unknown-none-softfloat` (needs `Metallium-kernel` next to this repository).

## The wallpaper

`os/share/wallpaper.*` is a photo by kazuend from Unsplash, under the Unsplash License; it is not covered by this repository's licence. See `os/share/wallpaper.LICENSE.md`.
