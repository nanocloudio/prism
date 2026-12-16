# Tiers

Prism is one engine admitted in tiers. A tier is a **profile**: the
capabilities a session built for it has, and the most a document compiled for
it may need. The same `no_std` source builds in each tier. The build chooses
the profile, and the profile chooses what is compiled in. How much a session
holds is its graph's to say, as params.

![One engine, admitted in tiers](../diagrams/tiers.svg)

## The two profiles

| | `panel` | `interactive` |
|---|---|---|
| Runs on | a microcontroller driving a panel (the RP2350) | Linux and the browser |
| Widest frame, unless the graph says | 480 device pixels | 3840 device pixels |
| Device pixel ratio | 1× | up to 3× |
| Sharpness | one ratio, baked | runtime |
| Tree | 128 nodes, 16 deep | 256 nodes, 64 deep |
| Document image | up to 12 KiB | up to 512 KiB |
| Text per document | 2 KiB | 4 KiB |
| Glyph packs | 1 | 8 |
| Frame | a draw list sent to the panel driver | rasterised in bands by the session |
| Document | compiled ahead, read in place from flash | compiled ahead, or while running |
| Images | 4, up to 32 px a side | 16, up to 256 px a side |
| Media elements | 1 | 2 |
| Capabilities | text, media, nesting, embeds | the panel's, and all the others but `paged` |

The values come from `modules/common/profile.rs`, which is the source of truth.

## What an instance holds

Each capacity is an integer param of `prism_session`, named as a refusal names
it: `max_nodes`, `max_text`, `max_ext`, `max_splits`, `max_flex`, `max_floats`,
`max_depth`, `max_ops`, `max_glyphs`, `effect_entries`, `max_items`,
`item_text`, `text_fonts`, `max_shaped`, `max_images`, `image_side`,
`max_media` and `doc_bytes`. Five more say what no document records:
`image_bytes` and `item_bytes`, the bytes the application's images and list
items take (each a product of two capacities); `draw_bytes`, one frame's draw
list; `frame_device_w`, the widest frame drawn, in device pixels; and
`pack_bytes`, the glyph packs read from files.

The session takes one block from its heap as it is made and carves every table
from it. The manifest's `heap_per_param` charges each figure, so the node's
memory budget shows what a document costs, and a graph that states its
document's figures pays for that document alone. A block that does not fit
refuses the instance.

Left unset, a figure is the target's default, whichever the variant: on a host
a generous one: the `interactive` column's, and enough for a long list to fill a
3840 × 2160 window with tiles (4096 nodes, 32 KiB of text, 512 records of a
list). On a microcontroller it is little
more than an empty document, so its graph states each. A graph with a document
it builds states each figure once, as a param of its own, and passes it to the
session and to the compiler (`capacities`), which refuses a document that
needs more where it needs it (`examples/panel/pico2w.yaml`).

A capacity never changes a pixel: a document is drawn the same by every session
that admits it, at the same size and ratio. The layout is always the surface's
own size. A surface wider than `frame_device_w` at its device pixel ratio is
drawn at the largest ratio the document serves that fits, with every box where it
was. One too wide at every ratio gets no frame, and the session says the width it
needs and the width it draws:

```text
[prism] the surface needs `frame_device_w` 5120; this session holds 3840
```

Three figures stay the build's, since each sizes an array on the stack or a
table compiled in: the longest run shaped at once, a gradient's stops, and the
glyph packs a session loads.

## Capabilities compile out

A capability is a bit in the profile, and the profile is a constant. A feature
a tier lacks is not switched off at run time. Its code folds away at build
time, which is what lets the panel session fit the RP2350's shared 240 KB state
arena. The panel build also carries a code ceiling for each instruction set it
builds for: 192 KiB for Thumb, 224 KiB for AArch64 and 264 KiB for wasm. A
build that grows past its ceiling fails.

The capabilities are `tables`, `text`, `compiles`, `media`, `script`, `cells`,
`animations`, `shaping`, `nested`, `embed`, `paged`, `raster`, `fallback`,
`float_wrap`, `bidi_layout`, `snap`, `groups`, `smil` and `run_pictures`. Every
build has `text`, `media`, `nested` and `embed`. `paged` belongs to the command
line and the conformance runner: no session draws pages, and each refuses an
image laid out in them by that name. `compiles` is the
session's side of asking a compiler for an image while it runs. The compiler is
never part of the session.

## Admission

A document is checked twice, once at each end.

**At compile time.** The compiler is given a profile name and checks the
document against its capacities and capabilities. A document that needs more
than the profile has is refused, with the place in the source:

```text
page.html:6:1: error: the `panel` profile lacks `tables`: it lays out no tables
```

A session whose document is compiled while it runs says what it is with each
request: its capabilities and what it holds of each capacity. The compiler then
refuses what that session would, at its place, and the graph states no figure
twice:

```text
page.html:9:3: error: a document draws more different gradients than its tree holds (1); the session holds 0
```

The image then records the capabilities it needs, and how much of each capacity
it needs with every template at its `data-max`. It records a capability only
where the document uses it, and not the profile it was compiled for: a page of
text and boxes compiled for `interactive` needs nothing a `panel` session lacks.
A list row's text and an application's pictures are counted at the most the
profile lets them be, so an image of a page with either may need more of those
capacities compiled for `interactive`.

**At run time.** A session admits an image when it has every capability the
image needs and holds as much of every capacity as the image records. Otherwise
it refuses the image and names the first thing it lacks, a capacity with both
figures:

```text
[prism] the document needs `tables`, which this session lacks
[prism] the document needs `max_nodes` 412; this session holds 256
```

A few needs are known only as the document runs: how many items of a windowed
list are in view, how many dashes a dashed line takes, and how many different
images the application sends. The image records the least of these, and a frame
that needs more than the session holds is logged as it is drawn.

What decides is what the document needs, never which profile it was compiled
for. A session with sound and no tables and one with tables and no sound each
admit a page that uses neither, and each refuse the other's.

## Choosing a tier

You choose a tier when you build, in two places that agree:

- the compiler's `profile` parameter, which says what to check a document
  against; and
- the session's build variant, which says what a device holds. A graph selects
  it with `variant: text_media` on the `prism_session` module; without one it
  takes `whole`, which has every capability but `paged`.

The `prism` command line does both for you: `--profile panel` renders the frame
a panel graph would draw, using the panel's RGB565 pixels.
