# How Prism Works

Prism draws a document in two halves that meet at one artefact, the document
image. This page describes each half, the image between them, and the
properties the split buys.

![From a document to pixels](../diagrams/pipeline.svg)

## The compiler

`prism_compile` takes HTML and CSS and produces a document image, or
diagnostics with a file, line and column. It works in four passes over fixed
arrays and allocates nothing:

1. **html**: elements, attributes and text, with entities decoded. Linked and
   inline style sheets are noted.
2. **css**: rules, selectors and declarations. `@media` conditions become
   expressions on the surface.
3. **cascade**: for each element, the rules that match it in specificity and
   source order, each under the condition it matches on. Each becomes a style
   row.
4. **emit**: nodes in pre-order with their bindings, rows, expressions and
   strings, plus the facts a session needs to admit the image.

The compiler admits what the engine draws. Anything else is an error that
names the place in the source, so a document is either drawn as written or
refused, never drawn differently.

A front end sits in front of the compiler. `prism_svgdoc` reads the input
first and hands the compiler a verdict: an HTML document's text, decoded to
UTF-8 as the HTML input stream decodes it; a document refused, with its
diagnostics; or the page an SVG document is lowered to. Keeping this in its
own module means the compiler links no XML parser, no decoders and none of the
tables of character encodings and references. Other front ends bind by MIME
type: `prism_markdown` turns CommonMark, with GFM tables, task lists,
strikethrough and autolinks, into the HTML the compiler takes.

## The document image

The image is a flat, little-endian blob that begins with the magic `PDIC` and
is read in place. There is nothing to parse at run time, so on a
microcontroller it can sit in flash and be used where it lies.

It holds, in order, a header, nodes in pre-order, each node's list of style
rows, the rows themselves, expression bytecode, strings, and then the fonts,
pictures, vector paths and media elements the document uses. The cascade,
selector matching and inheritance have already happened: a node applies its
rows in order, each under a condition, and takes its text and visibility from
the model.

The header records two things that matter later. It records the **needs** of
the document: the capabilities it uses, and how much of each capacity. And it
records the SHA-256 of each font file the glyph packs were baked from, in the
order a session's `fonts` parameter names the packs.

## The session

`prism_session` holds an application's model and one document image. On each
commit or change of surface it runs a frame:

1. **Instantiate** the image with the model, for the viewport the surface
   reports.
2. **Lay out** the tree.
3. **Paint** it into a draw list.
4. **Rasterise** the list one band per step and stream each band to the sink as
   a `VideoRaster` region, in RGB565 or RGBA8.

A frame is made in steps and sent in bands, so the session never holds a whole
frame buffer. On the panel tier the last two steps change. The session does not
rasterise: it sends the draw list to the panel driver, which draws it as it
scans out.

Input goes the other way. Pointer clicks and drags, held keys and gamepad focus
navigation are hit-tested against the tree on screen, and an activated element
leaves as a command for the application. [application-model.md](application-model.md)
describes that exchange.

## Fonts

Prism has no built-in font. A document names its fonts with `@font-face`, and
the build bakes each font file into a **glyph pack** at the pixel sizes and
device pixel ratios you list. The compiler checks the document against the
packs, and refuses text whose size or ratio has no strike in them. The session
draws from the same packs.

Baking happens at build time because strikes are what a small device can
afford. A pack is plain data that a panel driver can hold in flash.

## Resolution independence

Layout is in CSS pixels on every tier. What differs between tiers is how those
pixels are made at the surface's device pixel ratio, which a profile fixes as
its **sharpness**:

- **one**: a single ratio of 1×, baked at build time. Nothing scales. This is
  the panel.
- **baked**: the ratios a build lists are each baked, and a session draws at the
  nearest one its document serves.
- **runtime**: pictures are drawn at whatever ratio the surface has. An SVG
  that paths can draw is kept as its paths and stays sharp at any ratio. Text
  is still drawn from the strikes the build lists.

The interactive tier is runtime-sharp, with ratios up to 3×.

## Documents that arrive while running

On the interactive tier a session can take its document from a compiler
running beside it. With no `document` set and its `compile` and `compiled`
ports wired, it asks `prism_compile` for an image over Fluxor's `exchange`:
first to open the document, then once for each edit. The answer is taken whole
into a second buffer and replaces the old image between frames. The model,
scroll offsets and focus are kept. If the compile fails, the failure is logged
with its diagnostics and the document on screen stays.

The compiler is never inside the session. The session carries only the side
that asks, which is why the panel tier, with no compiler to call, stays small.

## Reading what a document names

A document refers to style sheets, pictures and fonts. `prism_loader` is the
policy gate between what a document names and what the graph allows. A
request is an `exchange` call whose target is a URL, and the answer is the
resource's bytes with a MIME type computed by the WHATWG MIME Sniffing
algorithm, or a typed refusal: `denied`, `not_found`, `malformed`, `too_large`
or `unsupported`.

It serves `file:` URLs and relative URLs under a granted root, `data:` URLs
(which need no grant), and http and https within the origins the graph grants.
Redirects are followed inside the grant and mixed content is upgraded or
blocked. Cookies, credentials, CSP and CORS are what only a user agent does
exactly, so a request that needs them is answered `unsupported`.

In a browser, the same-origin policy stops the loader from reading most other
origins itself. `prism_relay` answers that: it sits behind the page's
server and fetches other origins on the graph's behalf, inside the same grant.
