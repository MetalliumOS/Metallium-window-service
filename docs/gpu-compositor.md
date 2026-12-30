# GPU compositor plan

Status: stages 0-2 and 4 done (2026-12-17): every frame is a scene. Target: the OnePlus 6T (Adreno 630). Where the display driver keeps no pictures (QEMU), or when the GPU refuses a scene, the CPU draws the same scenes (`SoftScene`).

## Why

The service used to draw every window on the CPU into one screen buffer, and a glass pane was shaded where it was: the part of the screen under it goes to the GPU, is blurred and comes back. That round trip (copies, a hash to see whether the backdrop changed, kept pictures to avoid redoing it) made panels over changing content slow, and filled the GPU's 64 MiB picture pool.

Phones compose differently: every window is a picture in GPU memory, and the GPU draws the whole screen from them every frame. A glass pane blurs what the GPU has already drawn under it, at a fraction of the size, so it costs about a millisecond and is never cached. That is the design here.

## Design

- **Window pictures.** Each window's content is still drawn by the CPU (command lists, text, images), but into its own picture with transparency (premultiplied ARGB), and only where it changed. The picture lives in the GPU's pool.
- **Scene.** Each frame the service sends the GPU driver one list: for each window, bottom to top, its glass panes (rectangle, radius, blur, tint) and then its picture (source part, place on the screen, opacity, corner radius). A clear entry may carry a rectangle (else it is the whole screen): the black where an app's new page (`TRANSITION`) has not reached yet. Moving a window, sliding a page or pulling the drawer only changes numbers in the list.
- **Frame.** The driver draws the list straight into the display buffer being drawn, shading each pane from what is already drawn under it (read at half size on the screen's 64-pixel grid, halved several times, blurred small, enlarged back), then copies the result into the hidden scanout buffer and flips. Nothing changed: no GPU work. Pictures with transparency are drawn only where they have something (64-pixel tiles: opaque ones without blending, empty ones not at all).
- **Surfaces.** An app that draws its own pixels (the camera's viewfinder) writes them into shared memory (`SURFACE`); they become a picture the GPU scales into place.
- **Pictures of hidden windows** are kept while the pool has room, so recents and going back to an app cost nothing; the one left longest ago goes first when a shown window needs the space. A second pool above 4 GiB adds to the first.
- **No caching.** Kept layer and page pictures, glass memos, backdrop hashes, prebuild, damage rectangles and the CPU-composed screen are gone (stage 4). The black-over-white trick still gives each window picture its transparency until stage 3.

## Stages (each one tested on the phone before the next)

0. **A larger pool.** Map the GPU's block (slot 30) before the display buffers so a large block finds room (the kernel places big mappings at random in a 512 MiB window; seven 10 MiB buffers placed first break it up). Raise `IMAGE_PAGES` (192-256 MiB). Check that everything still works as before.
1. **Pictures and scene in the driver.** A picture allocator (allocate and free, not the bump pointer), ops to make, resize and free a picture and to upload changed parts into it, and `GPU_SCENE`: the list above, drawn into the offscreen picture, copied out and flipped. A self-test scene first.
2. **The service on the scene.** (Done; first behind a build flag, now always.) each window is drawn into its own picture when it changes (over black and over white at first, for transparency), and every frame becomes a scene. The CPU draws the same scenes for QEMU and as a fallback.
3. **A canvas with alpha** in `metallium-gfx` / `metallium-draw-soft`, so a window is drawn once with transparency.
4. **Remove the caching** (layer and page slots, memos, prebuild, restores, the `damage_hi` split) and simplify `SET_LAYER` / `SET_PAGE` to moving pictures. (Done in the service; the display driver still answers the old `GPU_GLASS` and `GPU_LAYER` ops, which nothing uses now.)
5. **Polish.** Smooth (anti-aliased) rounded edges (a new shader), several draws in one GPU submission, a scanout pitch the GPU can draw into directly, the colour fringe and rim of the glass.

## Risks

- A GPU hang resets the phone with no log: every new GPU step is small and is tried in a self-test before the compositor uses it.
- `alloc_contig` must find the larger pool below 4 GiB at boot.
- Rounded corners are geometry (a triangle fan) until stage 5, so their edges are not smoothed.
