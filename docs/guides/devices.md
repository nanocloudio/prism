# Choosing a build and its figures

A Prism session is told two things by the graph it runs in: which **build** of
it to use, and **how much** it holds. On Linux and in the browser you can leave
both out. On a small device you state both, so that the session takes no more
memory than its document needs. This guide finds them for one page.

It carries on from [running.md](running.md): the `prism` command is installed,
`$PRISM` is the checkout, and `/tmp/prism-demo` holds `hello.html`, `table.html`
and `fonts/font.ttf`.

## Pick a build

| Your document runs on | Build | In the graph |
|---|---|---|
| Linux or a browser | `whole` | nothing to say |
| a microcontroller, with a panel driver that draws the frame | `text_media` | `variant: text_media` |

`text_media` has text, boxes, pictures drawn as paths, media elements and nested
documents. It has no tables, animations, raster images or complex scripts:
[capabilities.md](../architecture/capabilities.md) has the list. Ask whether a
page gets by with it:

```sh
cd /tmp/prism-demo
prism check hello.html --font fonts/font.ttf --font-sizes 20,32 --session text_media
```

No output means yes. A page that uses something the build lacks is refused at
the place that uses it, as `table.html` is:

```sh
prism check table.html --font fonts/font.ttf --font-sizes 20,32 --session text_media
```

```text
/tmp/prism-demo/table.html:11:1: error: the session lacks `tables`: it lays out no tables
/tmp/prism-demo/table.html:11:8: error: the session lacks `tables`: it lays out no tables
/tmp/prism-demo/table.html:11:8: error: the session lacks `tables`: it lays out no tables
```

## Find the figures

Each figure is a *capacity*: how many nodes, how many bytes of text, and so on.
To learn what a page needs, check it against a session that holds nothing. Every
refusal names a figure:

```sh
check() {
  prism check hello.html --font fonts/font.ttf --font-sizes 20,32 \
    --session text_media --capacities "$1"
}
NONE=max_splits=0,max_floats=0,effect_entries=0,max_items=0,item_text=0,max_images=0,image_side=0,max_media=0

check max_nodes=0,max_text=0,max_ext=0,max_flex=0,max_ops=0,max_glyphs=0,max_shaped=0,max_depth=0,text_fonts=0,$NONE
```

```text
/tmp/prism-demo/hello.html:10:1: error: items in one flex container (3); the session holds 0
/tmp/prism-demo/hello.html:9:1: error: at its templates' `data-max` bounds the document may need more nodes than a tree holds (6); the session holds 0
/tmp/prism-demo/hello.html:9:1: error: at its templates' `data-max` bounds the document may need more text bytes than a tree holds (23); the session holds 0
/tmp/prism-demo/hello.html:9:1: error: at its templates' `data-max` bounds the document may need more draw operations in a frame than a session holds (62); the session holds 0
/tmp/prism-demo/hello.html:9:1: error: at its templates' `data-max` bounds the document may need more glyphs in a frame than a session draws (50); the session holds 0
/tmp/prism-demo/hello.html:9:1: error: at its templates' `data-max` bounds the document may shape more characters than a tree holds (31); the session holds 0
/tmp/prism-demo/hello.html:9:1: error: at its templates' `data-max` bounds the document may need more boxes with edges or limits than a tree holds (5); the session holds 0
```

In the names the graph uses that is `max_flex` 3, `max_nodes` 6, `max_text` 23,
`max_ops` 62, `max_glyphs` 50, `max_shaped` 31 and `max_ext` 5. (These are for
DejaVu Sans Mono. Another font may give other figures.)

Put them in and check again. Some needs are counted only once the rest
fits, so a second answer names more:

```sh
check max_nodes=6,max_text=23,max_ext=5,max_flex=3,max_ops=62,max_glyphs=50,max_shaped=31,max_depth=0,text_fonts=0,$NONE
```

```text
/tmp/prism-demo/hello.html:9:1: error: the document needs `max_depth` 3; the session holds 0
/tmp/prism-demo/hello.html:9:1: error: the document needs `max_ops` 88; the session holds 62
/tmp/prism-demo/hello.html:9:1: error: the document needs `max_glyphs` 75; the session holds 50
/tmp/prism-demo/hello.html:9:1: error: the document needs `text_fonts` 2; the session holds 0
```

Last, the size of the document image itself:

```sh
check max_nodes=6,max_text=23,max_ext=5,max_flex=3,max_ops=88,max_glyphs=75,max_shaped=31,max_depth=3,text_fonts=2,doc_bytes=0,$NONE
```

```text
<document>: error: the image is larger than a session holds, in bytes (928); the session holds 0
```

With `doc_bytes=928` in place of `doc_bytes=0` the check passes. Those ten are the
page's figures, and it needs nothing of the capacities in `NONE`. A figure you
leave out of `--capacities` is taken to be a host's, which is large, so state a
zero to find out.

A page with a list needs room for the longest one it may show, its `data-max`,
whatever the application sends.

## Put them in the graph

The compiler and the session must agree, so state each figure once, as a param
of the graph, and pass it to both. This graph runs on Linux, with a 480 × 480
surface in place of the panel:

```sh
cd $PRISM
mkdir -p target
cat > target/device.yaml <<'YAML'
target: linux
tick_us: 100

module_search_paths:
  - ../modules/app

platform:
  cli: {}

params:
  page:
    type: string
    required: true
    example: /tmp/prism-demo/hello.html
  font:
    type: string
    required: true
    example: /tmp/prism-demo/fonts/font.ttf
  # What the document needs, found with `prism check`.
  max_nodes: { type: integer, default: 6 }
  max_text: { type: integer, default: 23 }
  max_ext: { type: integer, default: 5 }
  max_flex: { type: integer, default: 3 }
  max_depth: { type: integer, default: 3 }
  max_ops: { type: integer, default: 88 }
  max_glyphs: { type: integer, default: 75 }
  text_fonts: { type: integer, default: 2 }
  max_shaped: { type: integer, default: 31 }
  doc_bytes: { type: integer, default: 928 }

assets:
  - name: mono.gpk
    build: "@font_baker"
    from: ${param:font}
    params: { sizes: "20,32", scales: "1" }
  - name: page.doc
    build: "@document_compiler"
    from: ${param:page}
    params:
      fonts: "${asset:mono.gpk}"
      session: text_media
      capacities: "max_nodes=${param:max_nodes},max_text=${param:max_text},max_ext=${param:max_ext},max_flex=${param:max_flex},max_depth=${param:max_depth},max_ops=${param:max_ops},max_glyphs=${param:max_glyphs},text_fonts=${param:text_fonts},max_shaped=${param:max_shaped},doc_bytes=${param:doc_bytes}"

modules:
  - name: prism_session
    variant: text_media
    document: ${asset:page.doc}
    fonts: ${asset:mono.gpk}
    max_nodes: ${param:max_nodes}
    max_text: ${param:max_text}
    max_ext: ${param:max_ext}
    max_flex: ${param:max_flex}
    max_depth: ${param:max_depth}
    max_ops: ${param:max_ops}
    max_glyphs: ${param:max_glyphs}
    text_fonts: ${param:text_fonts}
    max_shaped: ${param:max_shaped}
    doc_bytes: ${param:doc_bytes}
    draw_bytes: 8192
    frame_device_w: 480
  - name: traits
    type: linux_surface_traits
    width: 480
    height: 480

wiring:
  - from: traits.events
    to: prism_session.traits
  - from: prism_session.draw
    to: cli_out.bytes_in
YAML
```

Run it for a few seconds. The session has no end of its own, so `timeout` stops
it:

```sh
FLUXOR_LOG=info timeout 5 fluxor run target/device.yaml \
  --param page=/tmp/prism-demo/hello.html --param font=/tmp/prism-demo/fonts/font.ttf \
  > /tmp/prism-demo/frame.bin 2> /tmp/prism-demo/session.log
grep -o '\[prism\].*' /tmp/prism-demo/session.log
```

```text
[prism] frame digest=fbad70cd bytes=5107
```

The session drew one frame and sent it as a draw list, 5107 bytes long.
`draw_bytes` must hold that, so this page could do with 5107 in place of 8192.
Leave room if an application changes what the page shows.

To see the frame as a panel would show it, draw the page with
`prism hello.html ... --pixels rgb565`.

## When a figure is too small

A document that outgrows the figures fails when the graph is built, on your own
machine:

```sh
fluxor build target/device.yaml --param max_nodes=5 \
  --param page=/tmp/prism-demo/hello.html --param font=/tmp/prism-demo/fonts/font.ttf
```

```text
/tmp/prism-demo/hello.html:9:1: error: at its templates' `data-max` bounds the document may need more nodes than a tree holds (6); the session holds 5
```

A session given an image it has too little for draws nothing of it, and its log
says why. This is the log with the session's own `max_nodes` set to 5:

```text
[prism] the document needs `max_nodes` 6; this session holds 5
```

Other lines to look for:

| The log says | Raise |
|---|---|
| ``the surface needs `frame_device_w` 960; this session holds 480`` | `frame_device_w`, to the surface's width in device pixels |
| ``a frame's draw list is longer than `draw_bytes` `` | `draw_bytes`, to the `bytes=` of the frame |
| ``laying out needs `draw_bytes` 3152; this session holds 1024`` | `draw_bytes`: a `text_media` session lays out in the same memory |

An application that sends list items or images needs `item_bytes` or
`image_bytes` as well: the bytes they take in all.

## On the chip

`examples/panel/pico2w.yaml` is the same arrangement on a Raspberry Pi Pico 2 W.
Its params are the figures of a larger page, and it differs in three ways:

- the surface is `panel_surface_traits`, and `draw` goes to the panel's driver;
- the glyph pack and the icons' paths stay in flash, where the driver reads them
  (`draw_packs_held`, `draw_paths_held`);
- every figure the page needs is stated, because a session on a microcontroller
  holds close to nothing by default.

That graph does not build at present: the panel's driver needs more stack than
the chip's second core allows it. Read it for its arrangement.

## Where next

- [architecture/capabilities.md](../architecture/capabilities.md): every capability and capacity, and how a session decides
- [fonts.md](fonts.md): baking a pack with only the characters a device needs
- [architecture/composition.md](../architecture/composition.md): the graphs of a panel, a command line and a browser
