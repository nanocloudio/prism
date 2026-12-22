# Composition

Every executable part of Prism is a position-independent Fluxor module, and a
product is a graph that wires some of them together. This page describes the
parts, how they connect, and three products built from the same modules.

![One set of modules, three products](../diagrams/compositions.svg)

## Modules and wires

A module owns one job and talks through typed ports. The compiler has an
`input`, a `front` port that takes a front end's verdict, and `output`,
`diagnostics` and `exit` ports. The session has inputs for the surface, the
pointer, the gamepad, the application's model and a document's edits, and
outputs for pixels, commands and a draw list. [reference/modules.md](../reference/modules.md)
lists them all.

Two kinds of connection appear in a graph:

- **Wires** carry streams: pixels to a sink, a model from an application,
  pointer events from a platform module.
- **Exchanges** carry one request and its answer, with a body streamed each
  way. The session asks the compiler for an image this way. A document asks the
  loader for a resource this way. The decoder is asked for a raster image this
  way.

Because modules meet only at ports, you can add or remove a capability by
adding or removing a module and its wires. A graph with no `compile` wire
carries no compiler. A graph with no loader reads nothing it was not given.

## Front ends

A front end reads a source and gives the compiler something it can compile.
They sit in front of `prism_compile` on its `front` port.

- `prism_svgdoc` reads HTML and SVG documents. It runs for every graph that
  compiles.
- `prism_markdown` reads Markdown and produces the HTML its meaning defines.

A project binds a front end to a MIME type in `fluxor.toml`, under
`[uses.stacks]`. A bound name is `front_<type>_<subtype>`, with every other
character replaced by `-`, so Markdown is `front_text_markdown`. Adding a
source format means writing a module that fills the `front` port and binding
it, and the compiler does not change.

## Three products

### A panel

A document image is built once on your host, with the compiler checking it
against what the device's session has and holds. The core of the device graph is
three modules:

- a surface-traits module that reports the panel's size;
- `prism_session`, built as the `text_media` variant, with the image and a glyph
  pack in flash;
- the panel's driver, which receives the session's draw list.

The image is the only thing that crosses from the build host to the device.
No HTML, CSS or compiler is on the chip.

### A command line

The `prism` command is an applet over a graph per verb. For a render, the
graph is `prism_svgdoc` into `prism_compile` into `prism_cli`, whose frames go
to an image encoder that writes a PNG. The glyph packs are baked from the font
files named on the command line. The `check` and `compile` verbs use a shorter
graph with no encoder.

### A browser

The browser build runs the `whole` session as wasm. The surface, pointer
and gamepad come from browser modules, and the session draws to a canvas
module. The compiler and front end run beside the session, so a page can be
opened, edited and replaced while it is on screen. `prism_loader` reads what
the document names through the browser's own http, and `prism_relay` answers
cross-origin requests through the page's own origin.

## Other modules

- `prism_media` plays a document's `<audio>` and `<video src>`. The session
  asks on its `media` output. The module reads each element's source into a
  decoder, forwards the decoded audio to a sink while the element plays, and
  reports each element's state, stream time and duration back to the session.
  With no decoder wired it plays a WAV itself.
- `prism_ticker` gives the session the document timeline's time on a live
  display, for CSS animations and transitions, where no sink's stream time is
  the authority. The session asks (`clock_ask`) for each frame's time while
  what it shows changes with time, and the ticker answers on its interval's
  grid, so the session's frames pace the clock and nothing queues. A
  document at rest asks nothing, and neither module is stepped.

## Serving a browser build

The project's file server stack, `prism_files`, serves a scenario's root over
http and adds a route for the relay under `/.prism/relay/`. A browser graph reaches any origin its grant names through
that route.
