# Prism

Prism draws HTML, CSS and SVG. The same engine runs on a microcontroller
driving a 480 × 480 panel, on a Linux machine with a touchscreen, and in a
browser tab. It is built on Fluxor, so it is a set of small modules wired into
a graph, and each product is a different graph over the same modules.

Status: early. The documents Prism admits are a defined subset of HTML, CSS
and SVG. Anything outside it is refused with a file, line and column, never
guessed at.

<p align="center">
  <img src="docs/diagrams/pipeline.svg"
       alt="Documents go through front ends and the compiler into a document image; a session turns the image into frames for a sink. The image is the boundary between compile time and run time."
       width="920">
</p>

## The idea

A web page is a lot of work to draw: parse the markup, parse the style sheets,
match selectors, resolve the cascade, check fonts. A microcontroller has
neither the memory nor the need to do that on every boot.

Prism splits the work at one point. The compiler does everything that depends
only on the document and writes a flat, position-independent **document
image**. The session does everything that depends on the screen and the
application's data: it reads the image in place, lays it out for the surface it
has, paints it, and sends pixels to a display, one band at a time.

That split is what lets one engine cover very different machines:

- On a panel, the compiler runs on your build host. The device holds the image
  and the smaller of the two session builds, and never sees HTML or CSS.
- On Linux or in a browser, the compiler runs beside the session. The same
  engine then opens live documents, files and URLs.

<p align="center">
  <img src="docs/diagrams/capabilities.svg"
       alt="What decides whether a session draws a document. Its build says what it can do: text_media has text, media and nested documents, and whole adds the rest. Its graph says how much it holds. The document image records what the document uses and how much of it. The session draws a document it has all of that for, and refuses any other, naming the first thing it lacks."
       width="920">
</p>

A session is built with the **capabilities** it needs and given **capacities** by
its graph. The compiler checks a document against both, so a page that cannot fit
the panel fails on your build host, with its line and column, and not on the
device. The session checks again when it takes the image, and refuses one it has
too little for, naming what it lacks.

## Modules, not a monolith

Every executable part of Prism is a position-independent Fluxor module. What
runs is decided by the graph that wires them, not by a build flag:

<p align="center">
  <img src="docs/diagrams/compositions.svg"
       alt="Three module graphs from the same modules. Panel: a document image and surface traits feed prism_session, which sends a draw list to a panel driver. Command line: prism_svgdoc, prism_compile and prism_cli feed an image encoder that writes a PNG. Browser: the browser's surface and input feed prism_session, which draws to a canvas and calls the front end and compiler for documents, with a loader reading what documents name."
       width="920">
</p>

| Module | What it does |
|---|---|
| `prism_svgdoc` | Document front end: reads HTML or SVG, decodes it, and hands the compiler a verdict. |
| `prism_markdown` | A Markdown front end, bound by MIME type. |
| `prism_compile` | The compiler: HTML and CSS in, a document image or located diagnostics out. |
| `prism_session` | Instantiates an image with the application's model, lays it out, paints it and streams frames. |
| `prism_loader` | Reads what a document names (files, `data:`, http and https) inside a grant the graph gives it. |
| `prism_relay` | Lets a browser graph reach other origins through the page's own origin. |
| `prism_media` | Plays a document's `<audio>` and `<video src>` through a decoder. |
| `prism_ticker` | The clock behind CSS animations and transitions on a live display. |
| `prism_cli` | The `prism` command line: render, check, compile, inspect, view and diff. |

Because the modules only meet at typed channels, adding a capability means
adding a module and a wire. A graph that does not need the loader or the
compiler does not carry them.

## What it draws

Block, inline, flex, grid, table, float and positioned layout; text shaping
including bidirectional text and the complex scripts; backgrounds, borders,
shadows, gradients and transforms; SVG pictures kept as paths, so they stay
sharp at any device pixel ratio; CSS animations and transitions; images; media
elements; nested documents; paged output. A panel's session has a smaller set
of these, by design. [docs/architecture/capabilities.md](docs/architecture/capabilities.md)
lists what each build has.

Prism ships no fonts. A document names its fonts with `@font-face`, you supply
the files, and the build bakes each into a glyph pack at the sizes and device
pixel ratios you list. [docs/guides/fonts.md](docs/guides/fonts.md) shows how.

## Quick start

Install the suite CLI once, fetch the pinned artefacts and build the modules:

```sh
make -C ../fluxor install
fluxor sync
fluxor modules build --all
```

Install the `prism` command and draw a page:

```sh
fluxor install prism --link ~/.local/bin
prism page.html --font fonts/body.ttf --font-sizes 16,32 -o page.png
```

The [run guide](docs/guides/running.md) writes a small page from scratch and
takes it through every verb: render, check, compile and inspect, then checks it
for a device and runs the compiler as a graph of its own. The [device
guide](docs/guides/devices.md) picks a build and finds the figures a graph states.

## Layout

```text
modules/common/    shared no_std cores: document image, layout, text shaping,
                   draw list, rasteriser, glyph packs, the model
modules/app/       the modules above, as Fluxor stream components
modules/fixtures/  stand-in applications and probes that run on a graph
packaging/applet/  the prism command line: one graph per verb
packaging/stack/   prism_compile, prism_markdown and the file server as stacks
docs/              architecture, guides and reference
```

There is no Cargo workspace and no host runtime. Everything builds as `.fmod`
modules over shared `no_std` source.

## Documentation

Start with the [overview](docs/overview.md). The
[run guide](docs/guides/running.md) is the quickest way in, and
[how Prism works](docs/architecture/design.md) explains the split between
compiler and session.

## Licence

Apache 2.0. See [LICENSE](LICENSE).
