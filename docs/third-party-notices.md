# Third-party notices

Notices that third-party licenses require Liberty to carry. Dependencies
under MIT, Apache-2.0, BSD and similar licenses are listed by `cargo deny`
(`.config/deny.toml`); only terms that need an explicit acknowledgement are
reproduced here.

## Independent JPEG Group (via `jpeg-encoder`)

`liberty-image` encodes JPEG output with the `jpeg-encoder` crate, licensed
"(MIT OR Apache-2.0) AND IJG". Its forward DCT (`src/fdct.rs`,
`src/avx2/fdct.rs`) is ported from mozjpeg / libjpeg.

This software is based in part on the work of the Independent JPEG Group.

The IJG-derived code is copyright (C) 1991-2020, Thomas G. Lane, Guido
Vollbeding. It is provided "AS IS" without warranty of any kind, express or
implied; the authors accept no liability for damages of any kind. The IJG
authors' names may not be used in advertising or publicity relating to
Liberty.

## JavaScript packages (Console)

The Console build writes the licenses of the packages it bundles to
`third-party-licenses.md`. The container image keeps it in
`/usr/share/liberty/console/`.

## Geist and Geist Mono (Console)

The Console serves the Geist and Geist Mono fonts
(`apps/console/brand/fonts/`) under the SIL Open Font License, Version 1.1.
The copyright notice and full license are in
[`OFL.txt`](../apps/console/brand/fonts/OFL.txt), next to the fonts.
