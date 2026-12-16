# Capabilities, capacities and the surface

Three things decide what a session draws:

- its **capabilities**: what it can do, fixed when the module is built;
- its **capacities**: how much it holds, stated by the graph it runs in;
- its **surface**: the size and pixel ratio it draws at, reported while it runs.

A document image records the capabilities and capacities the document needs. A
session draws any document it has enough for, and refuses any other by name.

![What decides whether a session draws a document](../diagrams/capabilities.svg)

[guides/devices.md](../guides/devices.md) shows how to choose a build and find
the figures for a document of your own.

## Capabilities

`prism_session` ships in two builds. A graph picks one with `variant` on the
module, and gets `whole` if it says nothing.

| Build | For | Has |
|---|---|---|
| `text_media` | a microcontroller driving a panel | text, media elements, nested documents |
| `whole` | Linux and the browser | everything `text_media` has, and the rest of the table below |

A capability a build lacks is not switched off at run time. Its code is left
out, which is what lets the `text_media` session run on an RP2350. It also sends
its frame to the panel's driver as a draw list, where `whole` can rasterise the
frame itself.

| Capability | What it does | `text_media` | `whole` |
|---|---|---|---|
| `text` | draws text from glyph packs | yes | yes |
| `media` | `<audio>` and `<video src>` | yes | yes |
| `nested`, `embed` | `<iframe>`, `<object>` and `<embed>` | yes | yes |
| `tables` | lays out tables | | yes |
| `raster` | draws decoded pixels: raster images, background and mask images | | yes |
| `animations` | runs CSS animations and transitions | | yes |
| `smil` | runs the animations inside SVG pictures | | yes |
| `shaping` | shapes Arabic, Indic and other complex scripts | | yes |
| `fallback` | loads more than one glyph pack | | yes |
| `run_pictures` | draws colour glyphs that are pictures (COLR) | | yes |
| `float_wrap` | wraps text beside floats | | yes |
| `bidi_layout` | mirrors right-to-left containers, and places boxes in reordered lines | | yes |
| `snap` | snaps scrolling | | yes |
| `groups` | masks, and the reference boxes of `clip-path` | | yes |
| `compiles` | takes its document from a compiler while it runs | | yes |

`paged` is one more, for documents laid out in pages. The `prism` command and the
conformance runner have it and no session does. `script` and `cells` are names
for things no build does yet.

`whole` also publishes the accessibility tree (`a11y`). A document cannot ask for
that, so it is not a capability: a graph that wires it to a build without it is
refused when the graph is built.

## Capacities

A capacity is a param of `prism_session`. This is what each counts, and what a
session on Linux or in a browser holds when its graph does not say:

| Param | Counts | Default |
|---|---|---|
| `max_nodes` | nodes in the document's tree | 4096 |
| `max_text` | bytes of text | 32768 |
| `max_ext` | nodes with edges or size limits | 4096 |
| `max_splits` | blocks of text that paint a box of their own | 4096 |
| `max_flex` | items in one flex container | 512 |
| `max_floats` | floats in one formatting context | 64 |
| `max_depth` | how deeply elements nest | 64 |
| `max_ops` | draw operations in a frame | 8192 |
| `max_glyphs` | glyphs in a frame | 32768 |
| `max_shaped` | characters of text shaped | 32768 |
| `text_fonts` | fonts the text uses, each size one | 32 |
| `effect_entries` | different gradients, shadows, clips and transforms, of each | 32 |
| `max_items` | items in a list the application sends | 512 |
| `item_text` | bytes in one field of an item | 64 |
| `max_images` | images the application sends | 16 |
| `image_side` | the longest side of one, in pixels | 256 |
| `max_media` | media elements | 2 |
| `doc_bytes` | bytes of the document image | 524288 |

On a microcontroller the defaults are close to an empty document, so its graph
states each figure its document needs.

The session takes its memory once, when it is made, and sizes it from these
figures: a graph that states what its document needs pays for that document and
no more. If the memory is not there, the session is refused when it is made.

A capacity never changes what is drawn: every session of a build that admits a
document draws it the same at the same size and ratio. Between the two builds
there are two small differences. A long run of text is shaped in shorter pieces
by `text_media`, which can move a glyph by 1/64 of a pixel. And without `snap` a
session ignores scroll offsets its application sets, smooth scrolling and scroll
anchoring.

Three limits come with the build, and no graph states them:

| | `text_media` | `whole` |
|---|---|---|
| Glyph packs (`max_faces`) | 1 | 8 |
| Stops a gradient paints with (`gradient_stops`) | 16 | 32 |
| Characters shaped in one piece (a longer run is shaped in parts) | 32 | 128 |

Five more params state bytes that belong to no document, so no refusal of a
document names them:

| Param | Holds |
|---|---|
| `frame_device_w` | the widest frame drawn, in device pixels |
| `draw_bytes` | one frame's draw list; a `text_media` session also lays out in it |
| `item_bytes` | the application's list items |
| `image_bytes` | the application's images |
| `pack_bytes` | glyph packs read from files |

## The surface

The layout is always the surface's own size in CSS pixels, whatever the session
was built for, and follows it when it changes. The ratio a frame is drawn at is
the surface's, up to 3×. Text, and a picture that cannot be drawn as paths, are
drawn from the nearest ratio the document was compiled for.

A surface wider than `frame_device_w` at its ratio is drawn at the largest ratio
the document serves that fits, with every box where it was. One that is too wide
at every ratio gets no frame, and the session says what it needed:

```text
[prism] the surface needs `frame_device_w` 960; this session holds 480
```

## Admission

A document is checked at both ends.

**When it is compiled.** The compiler takes the name of the session's build
(`session`) and the figures the graph states (`capacities`), and refuses a
document that needs more, at the place in the source:

```text
table.html:11:1: error: the session lacks `tables`: it lays out no tables
```

Of a capacity it is given no figure for, it assumes the default above. A session
that asks for its document while it runs sends what it has and holds with the
request, so there the graph states nothing twice.

**When it runs.** The image records each capability the document uses and how
much it needs of each capacity, with every list at its `data-max`. The session
compares both with its own before it draws, and names the first it lacks, as these
two do:

```text
[prism] the document needs `tables`, which this session lacks
[prism] the document needs `max_nodes` 6; this session holds 5
```

What counts is what the document needs, not what it was compiled for. A page of
text and boxes compiled for `whole` is drawn by a `text_media` session that holds
enough. Two figures do follow the session a page was compiled for: the text of a
list's rows and the application's pictures are counted at the most that session
holds.

A few needs are known only while the document runs, such as how many items of a
windowed list are in view. The image records the least of these. A frame that
needs more than the session holds is logged as it is drawn.
