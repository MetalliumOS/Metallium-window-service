# GPU compositor plan

Status: started 2026-12-17. Target: the OnePlus 6T (Adreno 630). Machines without the GPU path (QEMU) keep the CPU compositor.

## Why

Today the service draws every window on the CPU into one screen buffer, and a glass pane is shaded where it is: the part of the screen under it goes to the GPU, is blurred and comes back. That round trip (copies, a hash to see whether the backdrop changed, kept pictures to avoid redoing it) is what makes panels over changing content slow, and what fills the GPU's 64 MiB picture pool.

Phones compose differently: every window is a picture in GPU memory, and the GPU draws the whole screen from them every frame. A glass pane blurs what the GPU has already drawn under it, at a fraction of the size, so it costs about a millisecond and is never cached. That is the design here.

## Design

- **Window pictures.** Each window's content is still drawn by the CPU (command lists, text, images), but into its own picture with transparency (premultiplied ARGB), and only where it changed. The picture lives in the GPU's pool.
- **Scene.** Each frame the service sends the GPU driver one list: for each window, bottom to top, its glass panes (rectangle, radius, blur, tint) and then its picture (source part, place on the screen, opacity, corner radius). Moving a window, sliding a page or pulling the drawer only changes numbers in the list.
- **Frame.** The driver draws the list into an offscreen picture (rows aligned for the GPU), shading each pane from what is already drawn under it (`blur_image`: halved several times, blurred small, enlarged back), then copies the result into the hidden scanout buffer and flips. Nothing changed: no GPU work.
- **No caching.** Kept layer and page pictures, glass memos, backdrop hashes, prebuild and the black-over-white trick go away once the GPU path works.

## Stages (each one tested on the phone before the next)

0. **A larger pool.** Map the GPU's block (slot 30) before the display buffers so a large block finds room (the kernel places big mappings at random in a 512 MiB window; seven 10 MiB buffers placed first break it up). Raise `IMAGE_PAGES` (192-256 MiB). Check that everything still works as before.
1. **Pictures and scene in the driver.** A picture allocator (allocate and free, not the bump pointer), ops to make, resize and free a picture and to upload changed parts into it, and `GPU_SCENE`: the list above, drawn into the offscreen picture, copied out and flipped. A self-test scene first.
2. **The service on the scene.** Behind a build flag: each window is drawn into its own picture when it changes (over black and over white at first, for transparency), and every frame becomes a scene. The CPU path stays for QEMU and as a fallback.
3. **A canvas with alpha** in `metallium-gfx` / `metallium-draw-soft`, so a window is drawn once with transparency.
4. **Remove the caching** (layer and page slots, memos, prebuild, restores, the `damage_hi` split) and simplify `SET_LAYER` / `SET_PAGE` to moving pictures.
5. **Polish.** Smooth (anti-aliased) rounded edges (a new shader), several draws in one GPU submission, a scanout pitch the GPU can draw into directly, the colour fringe and rim of the glass.

## Risks

- A GPU hang resets the phone with no log: every new GPU step is small and is tried in a self-test before the compositor uses it.
- `alloc_contig` must find the larger pool below 4 GiB at boot.
- Rounded corners are geometry (a triangle fan) until stage 5, so their edges are not smoothed.
