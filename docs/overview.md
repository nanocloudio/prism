# Prism Documentation

Prism is a document and presentation engine built on Fluxor. It draws HTML,
CSS and SVG on hardware as small as a microcontroller driving a panel and as
large as a browser tab, from one set of modules. A compiler turns a document
into a flat image; a session turns the image into frames. Where the work is
split decides which machine can run it, and Prism lets you choose.

## Start here

- [guides/running.md](guides/running.md): build the modules, draw a page with the `prism` command, and run the compiler as a graph of its own
- [architecture/design.md](architecture/design.md): the split between compiler and session, the document image, and the frame cycle
- [architecture/capabilities.md](architecture/capabilities.md): how one engine fits a panel and a browser, and what decides whether a session draws a document

## Architecture

How Prism works. These are the authoritative references.

- [architecture/design.md](architecture/design.md): the compiler, the document image, the session, fonts and resolution independence
- [architecture/capabilities.md](architecture/capabilities.md): capabilities, capacities and the surface, admission, and refusals
- [architecture/composition.md](architecture/composition.md): modules and graphs, front ends, the loader and relay, and three products built from the same modules
- [architecture/application-model.md](architecture/application-model.md): how an application binds data to a document and receives commands

## Guides

- [guides/running.md](guides/running.md): the `prism` command, checking a document for a device, and the compiler as a graph
- [guides/devices.md](guides/devices.md): picking a session build for a device, and the figures its graph states
- [guides/fonts.md](guides/fonts.md): supplying fonts, in the command and in a graph

## Reference

- [reference/modules.md](reference/modules.md): every module Prism ships, with its targets and ports
