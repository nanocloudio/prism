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
  and a session built for the `panel` tier, and never sees HTML or CSS.
- On Linux or in a browser, the compiler runs beside the session. The same
  engine then opens live documents, files and URLs.

<p align="center">
  <img src="docs/diagrams/tiers.svg"
       alt="Shared cores built in two tiers. The panel tier targets an RP2350: surfaces up to 480 by 480 at 1x, a 120 KiB session, a draw list sent to the panel driver. The interactive tier targets Linux and the browser: surfaces up to 1280 by 1024 at up to 3x, a 4 MiB session, frames rasterised in bands. A panel image is admitted by an interactive session, not the reverse."
       width="920">
</p>

A tier is a **profile**: a set of capacities and capabilities that the build
fixes. The compiler checks a document against the profile you name, so a page
that cannot fit the panel fails on your build host, with its line and column,
and not on the device. A session admits an image only when its own profile
holds the image's, and refuses it by name otherwise.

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
elements; nested documents; paged output. The panel tier admits a smaller set
of these, by design. [docs/architecture/tiers.md](docs/architecture/tiers.md)
lists what each tier holds.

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
takes it through every verb: render, check, compile, inspect, the panel tier,
and the compiler as a graph of its own.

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
