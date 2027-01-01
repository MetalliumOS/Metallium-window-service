# GPU compositor

Every frame is a scene, drawn by the GPU (written for an Adreno 630). Where the display driver keeps no pictures (QEMU), or when the GPU refuses a scene, the CPU draws the same scenes (`SoftScene`).

## Why

The service used to draw every window on the CPU into one screen buffer, and a glass pane was shaded where it was: the part of the screen under it goes to the GPU, is blurred and comes back. That round trip (copies, a hash to see whether the backdrop changed, kept pictures to avoid redoing it) made panels over changing content slow, and filled the GPU's 64 MiB picture pool.

Phones compose differently: every window is a picture in GPU memory, and the GPU draws the whole screen from them every frame. A glass pane blurs what the GPU has already drawn under it, at a fraction of the size, so it costs about a millisecond and is never cached. That is the design here.

## Design

- **Window pictures.** Each window's content is still drawn by the CPU (command lists, text, images), but into its own picture with transparency (premultiplied ARGB), and only where it changed. The picture lives in the GPU's pool.
- **Scene.** Each frame the service sends the GPU driver one list: for each window, bottom to top, its glass panes (rectangle, radius, blur, tint) and then its picture (source part, place on the screen, opacity, corner radius). A clear entry may carry a rectangle (else it is the whole screen): the black where an app's new page (`TRANSITION`) has not reached yet. Moving a window, sliding a page or pulling the drawer only changes numbers in the list.
- **Frame.** The driver draws the list straight into the display buffer being drawn, shading each pane from what is already drawn under it (read at half size on the screen's 64-pixel grid, halved several times, blurred small, enlarged back), then copies the result into the hidden scanout buffer and flips. Nothing changed: no GPU work. Pictures with transparency are drawn only where they have something (64-pixel tiles: opaque ones without blending, empty ones not at all).
- **Drawing into a picture.** A scene may draw part of itself into a picture that later entries take from: as an app starts, the wallpaper and particles are drawn once, and every swinging tile is cut from that.
- **Surfaces.** An app that draws its own pixels (the camera's viewfinder) writes them into shared memory (`SURFACE`); they become a picture the GPU scales into place.
- **Pictures of hidden windows** are kept while the pool has room, so recents and going back to an app cost nothing; the one left longest ago goes first when a shown window needs the space. A second pool above 4 GiB adds to the first.
- **No caching.** Kept layer and page pictures, glass memos, backdrop hashes, prebuild, damage rectangles and the CPU-composed screen are gone (stage 4). The black-over-white trick still gives each window picture its transparency until stage 3.

## Not done

- **A canvas with alpha** in `metallium-gfx` / `metallium-draw-soft`, so that a window is drawn once with transparency. Until then each window picture is drawn over black and over white, which together give its transparency.
- **The driver's old ops.** The display driver still answers `GPU_GLASS` and `GPU_LAYER`, which the window service no longer uses.
- **Pane polish.** The colour fringe, the bright rim line and the sharp-to-blurred fade of a glass pane are not drawn by the GPU.

## Care

- A GPU hang resets the phone with no log: every new GPU step is small and is tried in a self-test before the compositor uses it.
- The picture pool is contiguous memory below 4 GiB taken at boot; a second pool above 4 GiB adds to it.
