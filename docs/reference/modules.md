# Modules

Every module Prism ships, in the order a document meets them. Each builds as a
position-independent `.fmod`. The ports below are the module's wiring surface;
a port is an input (`in`) or an output (`out`). The manifest beside each module
under `modules/app/` is the authority on parameters and resources.

`prism_session` ships in two builds, `whole` (the default) and `text_media`, which
a graph picks with `variant`.
[capabilities.md](../architecture/capabilities.md) lists what each has. Every other
module works with both.

| Module | Role | Targets |
|---|---|---|
| `prism_svgdoc` | Document front end. Reads HTML and SVG, decodes HTML as the input stream does, and hands the compiler a verdict. | bcm2712, wasm, linux |
| `prism_markdown` | Markdown front end, bound by MIME type. Produces the HTML CommonMark 0.31.2 defines, with GFM tables, task lists, strikethrough and autolinks. | bcm2712, wasm, linux |
| `prism_compile` | The compiler. HTML and CSS in; a document image or located diagnostics out. Serves every session. | bcm2712, wasm, linux |
| `prism_session` | Holds the model and one image. Instantiates, lays out, paints and streams frames; hit-tests input and sends commands. | wasm, bcm2712, linux, rp2350 |
| `prism_loader` | The policy gate between what a document names and what the graph grants. Reads `file:`, `data:` and http(s) within a grant. | wasm, bcm2712, linux, rp2350 |
| `prism_relay` | Fetches other origins for a browser graph, through the page's own origin and inside the same grant. GET only. | bcm2712, linux |
| `prism_media` | Plays a document's media elements: reads each source into a decoder, forwards the audio, reports state and time. | wasm, bcm2712, linux, rp2350 |
| `prism_ticker` | Answers the session's asks with the document timeline's time, for animations and transitions on a live display. | wasm, bcm2712, linux |
| `prism_cli` | The `prism` command line's module. Runs the verb its graph was chosen for. | bcm2712, linux |

## prism_svgdoc

Document front end. Reads HTML and SVG, decodes HTML as the input stream does, and hands the compiler a verdict.

- in: `request_in`, `fetch_in`
- out: `front`, `request_out`, `fetch_out`

## prism_markdown

Markdown front end, bound by MIME type. Produces the HTML CommonMark 0.31.2 defines, with GFM tables, task lists, strikethrough and autolinks.

- in: none
- out: `front`

## prism_compile

The compiler. HTML and CSS in; a document image or located diagnostics out. Serves every session.

- in: `request_in`, `front`, `fetch_in`
- out: `output`, `diagnostics`, `exit`, `response_out`, `fetch_out`

## prism_session

Holds the model and one image. Instantiates, lays out, paints and streams frames; hit-tests input and sends commands.

- in: `traits`, `pointer`, `nav`, `model`, `video0`, `style`, `text`, `actions`, `video1`, `keys`, `media_state`, `clock`, `compiled`, `decoded`
- out: `pixels`, `commands`, `gamepad`, `draw`, `a11y`, `media`, `compile`, `decode`, `clock_ask`

The `text_media` build keeps no accessibility tree: it has neither `a11y` nor
`actions`, and a graph that wires one to it is refused when it is built.

## prism_loader

The policy gate between what a document names and what the graph grants. Reads `file:`, `data:` and http(s) within a grant.

- in: `request_in`, `decoded`, `handled`, `https_in`, `http_in`
- out: `response_out`, `decode`, `handle`, `https_out`, `http_out`

## prism_relay

Fetches other origins for a browser graph, through the page's own origin and inside the same grant. GET only.

- in: `request_in`, `https_in`, `http_in`
- out: `response_out`, `https_out`, `http_out`

## prism_media

Plays a document's media elements: reads each source into a decoder, forwards the audio, reports state and time.

- in: `requests`, `pcm`
- out: `encoded`, `audio`, `state`

## prism_ticker

Answers the session's asks with the document timeline's time, for animations and transitions on a live display. A document at rest asks nothing, so the ticker is not stepped.

- in: `ask`
- out: `clock`

## prism_cli

The `prism` command line's module. Runs the verb its graph was chosen for.

- in: `document`, `status`, `diagnostics`, `encoded`
- out: `stdout`, `stderr`, `exit`, `raster`
