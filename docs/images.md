# Images in the terminal

Programs show images in three ways, and Ringmaster takes all of them:

| Protocol | Programs |
| --- | --- |
| Kitty graphics | `kitten icat`, `viu`, `chafa`, `timg -pk`, Yazi, `ring view` |
| SIXEL | `img2sixel`, `gnuplot` (`set term sixelgd`), `lsix`, tmux built with sixel |
| iTerm2's `File=` | `imgcat`, `timg -pi`, `wezterm imgcat` |

They scroll with the text, move when the window gets wider or narrower, and are there again when a window attaches to a running terminal.

- **Right-click an image**: Copy Image, Save Image As… (a PNG).
- **Settings > Terminal > Inline images** (`inline_images` in `config.toml`) turns SIXEL and iTerm2 images off. Programs that ask are then told so. Kitty graphics always work.

## Try it

```sh
printf '\033Pq"1;1;120;30#1;2;100;80;0!120~-!120~-!120~-!120~-!120~\033\\\n'
printf '\033]1337;File=inline=1;width=20:%s\a\n' "$(base64 < picture.png | tr -d '\n')"
```

The first line draws a gold bar, the second one shows `picture.png` 20 columns wide.

## Details

- A SIXEL or iTerm2 image belongs to the cells it covers: text written over it, or erasing there, takes that part away. That is how programs written for these protocols clear their images. Text over a kitty image leaves it.
- After a sixel the cursor stands on the image's last row, in the column where the image began, as in xterm: one newline goes below it. Mode 8452 puts it to the right of the image. Mode 80 draws at the top left without scrolling.
- Dots a sixel doesn't draw show the terminal's background, or what was there before when the program asks for that (`P2=1`).
- `width` and `height` of iTerm2's files take cells, `px`, `%` and `auto`; an image wider than the space right of the cursor is made smaller. Files in parts (`MultipartFile`) work. PNG is read everywhere; JPEG, GIF (the first frame) and WebP with what the system has, which on Linux is ImageMagick.
- A file sent without `inline=1` is a download. Ringmaster never writes one to disk; a notification says which file it was.
- Images have the size they were sent for: a new font size doesn't rescale them.
- Limits: 64 MB a file; 8192 pixels a side and 33 million pixels an image; 1024 colors a sixel; 320 MB of images a terminal (the oldest go first).
- Programs that ask a terminal both for kitty graphics and for sixels are told about kitty graphics only: those have all colors.
