# Running Prism

Prism is a set of Fluxor modules. Running it means composing them into a graph
and running the graph. This guide starts with the `prism` command, which
composes a graph for you, then writes two graphs out by hand: the compiler on
its own, and a browser page. Every file is written out here, so nothing outside
this page is needed.

## Build

From the Prism checkout, install the suite CLI once, fetch the pinned artefacts
and build the modules:

```sh
make -C ../fluxor install
fluxor sync
fluxor modules build --all
export PRISM=$PWD
```

Install the `prism` command, which is an applet over a graph per verb:

```sh
fluxor install prism --link ~/.local/bin
prism --help
```

## A page to draw

Prism ships no fonts, so a document names the fonts it uses and you supply the
files ([fonts.md](fonts.md) covers this in full). Pick any TrueType file. On
Linux, this finds an installed monospace one:

```sh
export FONT=$(fc-match -f '%{file}' monospace)
```

Make a scratch directory with the font and a page in it:

```sh
mkdir -p /tmp/prism-demo/fonts && cd /tmp/prism-demo
cp "$FONT" fonts/font.ttf

cat > hello.html <<'HTML'
<!doctype html>
<style>
  @font-face { font-family: Mono; src: url(fonts/font.ttf); }
  body { margin: 0; padding: 24px; font: 20px Mono; background: #102a43; color: #f0f4f8; }
  h1 { margin: 0 0 12px; font-size: 32px; }
  .row { display: flex; gap: 12px; }
  .card { flex: 1; padding: 12px; background: #243b53; border-radius: 8px; }
</style>
<h1>Hello, Prism</h1>
<div class="row"><div class="card">one</div><div class="card">two</div><div class="card">three</div></div>
HTML
```

## Draw it

```sh
prism hello.html --font fonts/font.ttf --font-sizes 20,32 -w 480 -o hello.png
```

`-w` is the viewport width in CSS pixels, and the height follows the content.
`--font-sizes` lists the pixel sizes the font is baked at. A size the document
uses that is not listed is refused, with the line and column of the text that
needs it:

```text
/tmp/prism-demo/hello.html:10:18: error: a glyph pack it uses has no strike at its size at a scale the build serves: add the size to the pack's `sizes` (and the scale to its `scales`)
```

For a higher device pixel ratio, bake the sizes it needs. At 2×, 20 px text
needs a 40 px strike:

```sh
prism hello.html --font fonts/font.ttf --font-sizes 20,32,40,64 \
  -w 480 --scale 2 -o hello-2x.png
```

The result is 960 pixels wide. The layout is the same and only the pixels
differ.

## Check, compile and inspect

`check` compiles a document and reports its diagnostics. It writes nothing and
exits 1 when the document is refused:

```sh
prism check hello.html --font fonts/font.ttf --font-sizes 20,32
```

`compile` writes the document image, the artefact a session reads. It begins
with the magic `PDIC`:

```sh
prism compile hello.html --font fonts/font.ttf --font-sizes 20,32 -w 480 -o hello.doc
head -c 4 hello.doc
```

`inspect layout` writes the laid-out box tree as JSON, one box per line, in CSS
pixels:

```sh
prism inspect layout hello.html --font fonts/font.ttf --font-sizes 20,32 -w 480
```

`view` shows a document live in a desktop window, with pointer, keys and text
input, and `diff` compares two PNG files pixel for pixel. `prism <verb> --help`
lists a verb's options, and `--print-graph` prints the graph a command would
run without running it.

## Checking a document for a device

`check` takes the session a document is meant for: `--session`, the variant a
graph builds it as, and `--capacities`, the figures the graph states. Without
them it checks for the whole set on a host.

```sh
prism check hello.html --font fonts/font.ttf --font-sizes 20,32 \
  --session text_media --capacities max_nodes=64,max_ops=320
```

A document that needs more is refused, with the place in the source. Add a
table to a copy of the page and check it the same way:

```sh
cp hello.html table.html
echo '<table><tr><td>x</td></tr></table>' >> table.html
prism check table.html --font fonts/font.ttf --font-sizes 20,32 \
  --session text_media
```

```text
/tmp/prism-demo/table.html:11:1: error: the session lacks `tables`: it lays out no tables
/tmp/prism-demo/table.html:11:8: error: the session lacks `tables`: it lays out no tables
/tmp/prism-demo/table.html:11:8: error: the session lacks `tables`: it lays out no tables
```

The same document draws on the whole set, which has tables. To see what a
panel shows of a document its session admits, draw it with `--pixels rgb565`.
[devices.md](devices.md) goes on from here: choosing a build for a device, and
finding the figures its graph states.

## The compiler as a graph

The compiler is a module, so it runs in a graph of its own. This graph is the
front end, the compiler and the terminal: the document in, the image on
standard output, diagnostics on standard error. Write it inside the checkout,
where paths resolve against the file:

```sh
cd $PRISM
mkdir -p target
cat > target/compile.yaml <<'YAML'
target: linux
tick_us: 100

module_search_paths:
  - ../modules/app

platform:
  cli: {}

params:
  input:
    type: string
    required: true
    example: /tmp/prism-demo/hello.html
  font:
    type: string
    required: true
    example: /tmp/prism-demo/fonts/font.ttf

assets:
  - name: mono.gpk
    build: "@font_baker"
    from: ${param:font}
    params: { sizes: "20,32", scales: "1" }

modules:
  - name: prism_svgdoc
    input: ${param:input}
  - name: prism_compile
    input: ${param:input}
    fonts: ${asset:mono.gpk}

wiring:
  - from: prism_svgdoc.front
    to: prism_compile.front
  - from: prism_compile.output
    to: cli_out.bytes_in
  - from: prism_compile.diagnostics
    to: cli_out.err_in
  - from: prism_compile.exit
    to: cli_out.exit_in
YAML

fluxor run target/compile.yaml --param input=/tmp/prism-demo/hello.html \
  --param font=/tmp/prism-demo/fonts/font.ttf 2>/dev/null > /tmp/prism-demo/hello.doc
head -c 4 /tmp/prism-demo/hello.doc
```

The `font_baker` asset bakes the font file into a glyph pack at the sizes and
ratios listed, and `fonts` hands the pack to the compiler. Everything the
`prism` command does is a graph like this one with more modules wired in.
[architecture/composition.md](../architecture/composition.md) shows the others.

## A browser page

The same page in a browser is a different graph over the same modules. The
compiler runs at build time here, as an asset. The `whole` session runs
as wasm and draws to a canvas, and the browser supplies the surface and the
pointer:

```sh
cat > target/browser.yaml <<'YAML'
target: wasm

module_search_paths:
  - ../modules/app

scenario:
  name: prism_hello
  host:
    port: 9877
  bindings:
    - serve: main

presentation:
  layout: stacked
  surfaces:
    - { id: screen, role: display, module: display }

platform:
  pointer: {}

params:
  page:
    type: string
    required: true
    example: /tmp/prism-demo/hello.html
  font:
    type: string
    required: true
    example: /tmp/prism-demo/fonts/font.ttf

assets:
  - name: mono.gpk
    build: "@font_baker"
    from: ${param:font}
    params: { sizes: "20,32", scales: "1" }
  - name: page.doc
    build: "@document_compiler"
    from: ${param:page}
    params: { fonts: "${asset:mono.gpk}", scales: "1" }

modules:
  - name: prism_session
    document: ${asset:page.doc}
    format: rgba8
    fonts: ${asset:mono.gpk}
  - name: traits
    type: wasm_browser_surface_traits
  - name: display
    type: wasm_browser_canvas
    width: 3840
    height: 3840

wiring:
  - from: traits.events
    to: prism_session.traits
  - from: pointer.events
    to: prism_session.pointer
  - from: prism_session.pixels
    to: display.pixels
    buffer_bytes: 65536
YAML

fluxor run target/browser.yaml --param page=/tmp/prism-demo/hello.html \
  --param font=/tmp/prism-demo/fonts/font.ttf
```

Open `http://localhost:9877/`. The page fills the window, and the layout
follows the window's size as you resize it. The canvas is as wide as the widest
frame the session draws, its `frame_device_w` param (3840 unless set): a window
wider than that in device pixels is drawn at a lower ratio, with the same layout.
Stop the run with Ctrl+C.

The session in this graph is the one that ran on the command line, reading an
image the build produced. Wiring `prism_session.compile` to a front end and a
compiler, as a browser graph that opens URLs does, lets it take documents while
it runs.

## Where next

- [fonts.md](fonts.md): how fonts reach a document, in the command and in a graph
- [devices.md](devices.md): picking a build and stating figures for a document
- [architecture/design.md](../architecture/design.md): what the compiler and the session each do, and why
- [architecture/composition.md](../architecture/composition.md): the modules and the graphs they make
- [reference/modules.md](../reference/modules.md): every module and its ports
