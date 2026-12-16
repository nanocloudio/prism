# Supplying Fonts

Prism ships no fonts. A document names the fonts it uses with `@font-face`, and
you supply the files. Each file is baked into a **glyph pack**, a set of
pre-drawn strikes at the pixel sizes and device pixel ratios you list, and the
compiler and the session both read the pack. This page covers how a font gets
from a file on your disk to pixels.

Use any font you are licensed to use. The baker reads TrueType, OpenType with
CFF or CFF2 outlines, bitmap-only colour fonts, and any of these wrapped as
WOFF or WOFF2. On Linux, `fc-match -f '%{file}\n' monospace` prints the path of
an installed font to start with.

## With the `prism` command

Name the font in the document, and pass the same file to the command:

```html
<style>
  @font-face { font-family: Body; src: url(fonts/body.ttf); }
  body { font: 16px Body; }
</style>
```

```sh
prism page.html --font fonts/body.ttf --font-sizes 16,24 -o page.png
```

Three rules connect the two:

- **The file is the link.** `--font` is matched to the `@font-face` rule whose
  `src` resolves to the same file. A `src` that does not resolve to a file you
  passed, or cannot be read, is refused with the line it is on.
- **Sizes are listed, not discovered.** `--font-sizes` is a comma-separated
  list of CSS pixel sizes. Text at a size with no strike in the pack is
  refused, with the line and column of the text. The default is 16.
- **Ratios multiply sizes.** At `--scale 2`, 16 px text needs a 32 px strike.
  List both sizes, `--font-sizes 16,32`, or the compiler refuses the document
  and tells you to add the size and the scale.

`--font` is repeatable, once per file, up to 16 files. All of them use the same
`--font-sizes`.

## In a graph

A graph does the same work with an asset. The `font_baker` build step takes the
font file as `from` and writes a pack:

```yaml
assets:
  - name: body.gpk
    build: "@font_baker"
    from: fonts/body.ttf
    params: { sizes: "16,24", scales: "1,2", chars: "U+0020-00FF" }

modules:
  - name: prism_compile
    fonts: ${asset:body.gpk}
    scales: "1,2"
  - name: prism_session
    fonts: ${asset:body.gpk}
```

The baker's parameters are:

| Parameter | Meaning |
|---|---|
| `sizes` | CSS pixel sizes to bake, comma-separated. Default `16`. |
| `scales` | Device pixel ratios to bake, comma-separated. Default `1`. |
| `chars` | The characters to keep, as code point ranges such as `U+0020-00FF`. Default: all. |
| `chars_from` | A text file whose every character is kept, usually an earlier asset. |
| `format` | `a8` (coverage strikes, the default), or `picture` to bake outlines as paths. |
| `variations` | An instance of a variable font, such as `wght=700`. |

A pack grows with its sizes, ratios and characters, so list what a document
needs and no more. That is what keeps a pack small enough for a panel's flash.

Several faces go in as a comma-separated list. The compiler and the session
must name the same packs in the same order:

```yaml
    fonts: "${asset:body.gpk},${asset:bold.gpk},${asset:mono.gpk}"
```

A session loads one glyph pack in the `text_media` build and eight in `whole`, so
that is how many faces a document for it uses.

## Generic families

A document that says `font-family: sans-serif` or `monospace` leaves the choice
of font to the user agent. Prism has no default, so a generic family is refused
until the graph names the font behind it. The compiler's `ua_generic`
parameter maps a generic family, or `default` for the initial `font-family`, to
the SHA-256 of a font file whose pack `fonts` supplies:

```sh
sha256sum fonts/body.ttf fonts/mono.ttf
```

```yaml
  - name: prism_compile
    fonts: "${asset:body.gpk},${asset:mono.gpk}"
    ua_generic: "default+sans-serif=<sha256 of body.ttf>,monospace=<sha256 of mono.ttf>"
```

Each entry is `<family>[+<family>...]=<sha256>[+<sha256>...]`, and a family may
fall back through more than one file. The `prism` command takes no generic
families: name the font with `@font-face` there.

## Where fonts are read

- **Compile time.** The baker runs on your build host, so a font file never
  needs to exist on the device. The compiler checks the document against the
  pack and records the pack's file digest in the image.
- **A panel.** The panel driver holds the pack in flash and the session draws
  from it in place. The pack is a build artefact, like the document image.
- **A host or a browser.** The session reads the pack as an asset of the graph.
  It holds up to 64 MiB of them unless the graph says otherwise (`pack_bytes`).

[../architecture/design.md](../architecture/design.md) explains why fonts are
baked rather than loaded.
