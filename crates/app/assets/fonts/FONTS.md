# Bundled fonts

All five fonts cover Latin-1, Latin Extended-A/B, IPA, the Greek letters IPA uses (β θ χ), arrows,
and box drawing. The default is **DejaVu Sans Mono**. The others are user options.

| File | Font | Upstream | Kind | License | sha256 of the upstream download |
|---|---|---|---|---|---|
| `dejavu-sans-mono.ttf` | DejaVu Sans Mono 2.37 (default) | github.com/dejavu-fonts/dejavu-fonts, `dejavu-fonts-ttf-2.37.zip` | outline | Bitstream Vera + public-domain changes, `licenses/dejavu-sans-mono.txt` | `7576310b219e04159d35ff61dd4a4ec4cdba4f35c00e002a136f00e96a908b0a` |
| `fixedsys-excelsior.ttf` | Fixedsys Excelsior 3.02 | github.com/kika/fixedsys, `FSEX302.ttf` | pixel, 16 px grid | Public domain / CC0, stated in the README only, `licenses/fixedsys-excelsior-README.md` | `842f8fbf80f57d867aeb1d2988140d3ea8b4718e5f687035b0a3b66756df3899` |
| `unifont.otf` | GNU Unifont 18.0.02 | unifoundry.com, `unifont-18.0.02.otf` | pixel, 16 px grid | SIL OFL 1.1, or GPLv2+ with the font embedding exception, `licenses/unifont.txt` | `0ff8da810d395c4211187c4a2dcb5e0daf93a97e175ffc68f1a96d99d622a8e7` |
| `cozette.ttf` | Cozette (vector) 1.30.0 | github.com/slavfox/Cozette, `CozetteVector.ttf` | pixel, 13 px grid | MIT, `licenses/cozette.txt` | `2d54a586f824f32d9d2dd01ec3b990c2a4d6445efa77e20177efe382ebe51627` |
| `iosevka-term.ttf` | Iosevka Term 34.9.2 Regular | github.com/be5invis/Iosevka, `PkgTTF-IosevkaTerm-34.9.2.zip` | outline | SIL OFL 1.1, `licenses/iosevka.md` | `5a11f4194706b48545d4cf65bd0a44607a052bacb6bb7320cbb4311b9051de08` |

Pixel fonts are sharp only at whole multiples of their grid size.

## How the files were made (fontTools `pyftsubset`)

```sh
U="U+0020-007E,U+00A0-024F,U+0250-02FF,U+0300-036F,U+0370-03FF,U+1D00-1DBF,U+1E00-1EFF,U+2000-206F,U+20AC,U+2100-215F,U+2190-21FF,U+2212,U+2500-257F,U+25A0-25FF,U+FFFD"
pyftsubset <upstream file> --unicodes="$U" --output-file=<file>
# Unifont also needs --no-prune-unicode-ranges (its OS/2 table sets bit 123)
```

The subsets keep the upstream font names. This is a dev-time step. The app never downloads fonts.
