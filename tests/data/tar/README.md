Made with Windows' own `C:\Windows\System32\tar.exe` (bsdtar 3.8.9), from four small files: an
empty one, the numbers 0 to 4999, and two with Arabic names, one too long for a plain header.

`plain-pax.tar` and `plain-gnu.tar` keep the long name each in their own way; the others are
bsdtar's default format compressed with `-z`, `-j`, `-J` and `--zstd`.
`plain-gnu.tar` has its names in code page 720, that of the machine it was made on.
