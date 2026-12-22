# Assets

## SumatraPDF.exe

A copy of SumatraPDF 3.6.1 (portable, 64-bit, about 20 MB), so that a build needs no download. The setup installs it beside `PrintAgent.exe`, which runs it to print. It is neither embedded in the agent nor extracted at runtime: a program that writes an executable to disk and starts it looks like malware to an antivirus. The file also keeps the Authenticode signature of its author.

To change the version, download a portable 64-bit build from <https://www.sumatrapdfreader.org/download-free-pdf-viewer>, replace the file, then update the version in `SUMATRAPDF-NOTICE.txt`, here, in `../README.md` and in `../THIRD-PARTY-NOTICES.md`.

SumatraPDF is under the GPL v3.0 or later: see `SUMATRAPDF-NOTICE.txt`.

## icon.svg, icon.ico

`icon.svg` is the source of the application icon: [`noto:printer`](https://icon-sets.iconify.design/noto/printer/), the printer of Google's Noto Emoji (U+1F5A8), under the Apache License 2.0.

`icon.ico` holds it at 16, 20, 24, 32, 40, 48, 64, 128 and 256 px. The setup uses it, and `build.rs` puts it in `PrintAgent.exe` and extracts three sizes from it:

- 32 px for the tray icon
- 64 px for the window
- 256 px, which must be stored as PNG, for the notifications

To rebuild it after a change of the SVG, render each size with [ImageMagick](https://imagemagick.org/) 7, then join them (PowerShell, from this folder):

```powershell
$pngs = foreach ($size in 16, 20, 24, 32, 40, 48, 64, 128, 256) {
    $png = "$env:TEMP\printagent-icon-$size.png"
    magick -background none -density 384 icon.svg -resize "${size}x${size}" $png
    $png
}
magick @pngs icon.ico
Remove-Item $pngs
```

## icons/

Icons of the panel, embedded in the agent: `activity`, `globe` and `printer` of [Lucide](https://lucide.dev) (ISC license), drawn in white because the panel tints them. The other icons of the panel come from FastFrame. See `../THIRD-PARTY-NOTICES.md`.

## test-page.pdf

The page printed by the **Test page** button of the panel, embedded in the agent.
