# The devstack mark

A plate over two layers: the stack, with the build that runs now on top.

| File | What |
|---|---|
| [`mark.svg`](mark.svg) | The mark alone, no background |
| [`devstack-dark.svg`](devstack-dark.svg) | Mark and wordmark, for a dark background |
| [`devstack-light.svg`](devstack-light.svg) | Mark and wordmark, for a light background |

<p>
  <img src="devstack-dark.svg" alt="devstack, on dark" height="44" style="background:#0f1115;padding:12px 16px;border-radius:10px">
  <img src="devstack-light.svg" alt="devstack, on light" height="44" style="background:#fff;padding:12px 16px;border-radius:10px">
</p>

## Construction

On the favicon's 512 × 512 tile (corner radius 112, `#0f1115`):

- **Plate:** the rhombus `256,92 416,172 256,252 96,172` (2 : 1, isometric),
  filled and stroked 24 wide with round joins, so its corners are soft.
- **Layers:** two chevrons, `96,252 → 256,332 → 416,252` and 80 lower,
  stroked 40 wide with round caps and joins; the lower one at 55 % opacity.
- The drawn mark spans 84–428 × 80–432, centred on the tile. The maskable
  app icon scales it to 0.8 so it stays inside the safe circle.

Where it is drawn small, it is drawn bolder: the dashboard's top bar (22 px)
and the tray icon widen the strokes.

## Colours

| | | |
|---|---|---|
| Plate | `#3ecf8e` | the dashboard's `--ok` |
| Layers | `#5b8cff` | the dashboard's `--accent` |
| Tile | `#0f1115` | |
| Wordmark on dark | `#e8eaf0` | |
| Wordmark on light | `#14161b` | |

In the tray the plate takes the state's colour (running, busy, attention,
idle); on macOS the mark is a template image in one colour
(`crates/devstack-desktop/src/tray/assets/`). On the favicon a red or yellow
dot top right says something needs attention.

## Wordmark

`devstack` in Inter Bold, tracking −2 %, with `dev` at 55 % opacity. The
letters are outlined into the SVG files, so they need no font. Inter is
under the SIL Open Font License 1.1, which allows this.

The mark sits left of the wordmark, its drawn height 1.26 × the cap height,
centred on the capitals, one cap height × 0.55 away.
