# The Application Model

An application supplies state and meaning, and Prism draws. The two sides meet
at two ports on `prism_session`: the application sends its state in on `model`
and receives what the user did on `commands`.

## State in

The application sends its state as FMP messages:

| Message | Sets |
|---|---|
| `model.reset` | clears the model |
| `model.int` | a named integer |
| `model.text` | a named string |
| `model.count` | the length of a named list |
| `model.item` | a field of one item in a list |
| `model.commit` | applies everything sent since the last commit |

Nothing changes on screen until a commit, so a batch of updates arrives as one
frame. `modules/common/model.rs` specifies the messages and holds the store,
the decoder and a snapshot encoder. Images travel in `model.image` messages,
sent once and kept outside snapshots (`modules/common/images.rs`). Both are
self-contained, so a producer in another project can mount them from the
published `prism-common` source.

A running game's frames can go straight to `prism_session.video0` as
`VideoRaster` regions. `video1` takes a second source for the same image.

## The document binds the model

The document is the application's. It binds the model by name in ordinary
markup:

| Attribute | Effect |
|---|---|
| `data-text` | an element's text comes from a model value |
| `<template data-each data-max>` with `data-field` | one copy of the template per list item, up to `data-max` |
| `data-show`, `data-hide` | visibility follows a model value |
| `data-class-*` | a class is on or off by a model value |
| `data-command` with `data-arg` | activating the element sends a command, with an argument |
| `<img data-image>` | a picture from `model.image` |
| `data-gamepad-button` | a gamepad button activates the element |

The compiler turns each binding into expressions and conditions in the image,
so binding costs nothing at run time that the document did not already ask for.
`data-max` is what lets the compiler know the largest tree a template can
produce, and so refuse a document that could outgrow its profile.

A graph builds the document as an asset and names it to the session:

```yaml
assets:
  - name: album_browser.doc
    build: "@document_compiler"      # bound to Prism's prism_compile stack
    from: documents/album_browser.html
modules:
  - name: prism_session
    document: ${asset:album_browser.doc}
```

The project binds `document_compiler = "prism_compile"` under `[uses.stacks]`.

## Commands out

Pointer clicks and drags, held keys and gamepad focus navigation are
hit-tested against the tree on screen. An activation leaves on `commands` as an
FMP message: the activated element's verb, with its argument as a 16-bit
little-endian payload when it has one. A link's message carries its `href` as
written. The application acts on the command, changes its model and commits.

The session also offers a virtual gamepad for an on-screen pad, on its
`gamepad` output.
