"""Build font.wad: the engine's text font, redrawn for the panel's 144 lines.

The engine draws its messages, the automap's lines and its option menus in one
font (the STCFN lumps), in a 320x200 frame scaled to whatever the screen is. Below
320x200 it always fits that frame to the screen (dsda_EvaluatePatchScale in
src/dsda/stretch.c), so at 256x144 every glyph is shrunk to 0.8 by 0.72 and loses
a row or a column of its seven, which is what made the text unreadable. No option
changes that, so the font is replaced instead and drawn for the scaling it gets.

Inside one patch the scaling is predictable sideways and not downwards.
V_DrawMemPatch in src/v_video.c steps through the columns from the patch's own
left edge, so screen column j always shows source column j * 1.25 and source
columns 4 and 9 are never shown: they copy the column before them. Rows are
stepped from a phase that depends on where the patch lands on screen
(R_DrawColumn in src/r_drawcolumn.inl), so a row one source pixel tall is shown
on some lines and lost on others. Every row of a glyph is therefore two source
rows, which a step of 1.39 cannot jump over, on an opaque box that makes each
column one run of pixels from top to bottom, since each run starts the step
again. The step also runs one row past the bottom and wraps to the top, so the
top row is box: it reads as a margin either way.

On the panel each glyph is five rows of ink, seven or eight rows with its box,
light ink on a dark box, about as wide as the engine's own. The option menus step
their lines by nine source rows whatever the font (M_DrawScreenItems in
src/m_menu.c), less than this font's eleven, so there each line but the last
loses its bottom row to the box of the line under it.

The engine draws a few labels in red, which the panel shows as dark grey on the
dark box. DSDATC, the engine's table of text colours (src/dsda/text_color.c),
turns those grey here.

    python3 apps/doom/make-font.py apps/doom/font.wad
"""

import struct
import sys

# Palette indices. White and black are bright and dark under every colour the
# engine translates text into (dsda_GenerateCRTable maps by lightness).
INK = 4
BOX = 0

# Screen column or row of the design -> source column or row of the patch.
COLS = [0, 1, 2, 3, 5, 6, 7, 8]
HEIGHT = 11

GLYPHS = {
    "!": ["#", "#", "#", ".", "#"],
    '"': ["#.#", "#.#", "...", "...", "..."],
    "#": [".#.#.", "#####", ".#.#.", "#####", ".#.#."],
    "$": [".###", "##..", ".##.", "..##", "###."],
    "%": ["#..#", "..#.", ".#..", "#...", "#..#"],
    "&": [".#..", "#.#.", ".#.#", "#.#.", ".#.#"],
    "'": ["#", "#", ".", ".", "."],
    "(": [".#", "#.", "#.", "#.", ".#"],
    ")": ["#.", ".#", ".#", ".#", "#."],
    "*": ["#.#", ".#.", "###", ".#.", "#.#"],
    "+": ["...", ".#.", "###", ".#.", "..."],
    ",": ["..", "..", "..", ".#", "#."],
    "-": ["...", "...", "###", "...", "..."],
    ".": [".", ".", ".", ".", "#"],
    "/": ["...#", "..#.", ".#..", "#...", "#..."],
    "0": [".##.", "#..#", "#..#", "#..#", ".##."],
    "1": [".#", "##", ".#", ".#", ".#"],
    "2": ["###.", "...#", ".##.", "#...", "####"],
    "3": ["###.", "...#", ".##.", "...#", "###."],
    "4": ["#..#", "#..#", "####", "...#", "...#"],
    "5": ["####", "#...", "###.", "...#", "###."],
    "6": [".##.", "#...", "###.", "#..#", ".##."],
    "7": ["####", "...#", "..#.", ".#..", ".#.."],
    "8": [".##.", "#..#", ".##.", "#..#", ".##."],
    "9": [".##.", "#..#", ".###", "...#", ".##."],
    ":": [".", "#", ".", "#", "."],
    ";": ["..", ".#", "..", ".#", "#."],
    "<": ["..#", ".#.", "#..", ".#.", "..#"],
    "=": ["...", "###", "...", "###", "..."],
    ">": ["#..", ".#.", "..#", ".#.", "#.."],
    "?": ["###.", "...#", ".##.", "....", ".#.."],
    "@": [".##.", "#..#", "#.##", "#...", ".###"],
    "A": [".##.", "#..#", "####", "#..#", "#..#"],
    "B": ["###.", "#..#", "###.", "#..#", "###."],
    "C": [".###", "#...", "#...", "#...", ".###"],
    "D": ["###.", "#..#", "#..#", "#..#", "###."],
    "E": ["####", "#...", "###.", "#...", "####"],
    "F": ["####", "#...", "###.", "#...", "#..."],
    "G": [".###", "#...", "#.##", "#..#", ".###"],
    "H": ["#..#", "#..#", "####", "#..#", "#..#"],
    "I": ["###", ".#.", ".#.", ".#.", "###"],
    "J": ["...#", "...#", "...#", "#..#", ".##."],
    "K": ["#..#", "#.#.", "##..", "#.#.", "#..#"],
    "L": ["#...", "#...", "#...", "#...", "####"],
    "M": ["#...#", "##.##", "#.#.#", "#...#", "#...#"],
    "N": ["#..#", "##.#", "#.##", "#..#", "#..#"],
    "O": [".##.", "#..#", "#..#", "#..#", ".##."],
    "P": ["###.", "#..#", "###.", "#...", "#..."],
    "Q": [".##.", "#..#", "#..#", "#.#.", ".#.#"],
    "R": ["###.", "#..#", "###.", "#.#.", "#..#"],
    "S": [".###", "#...", ".##.", "...#", "###."],
    "T": ["###", ".#.", ".#.", ".#.", ".#."],
    "U": ["#..#", "#..#", "#..#", "#..#", ".##."],
    "V": ["#..#", "#..#", "#..#", ".##.", ".##."],
    "W": ["#...#", "#...#", "#.#.#", "##.##", "#...#"],
    "X": ["#..#", "#..#", ".##.", "#..#", "#..#"],
    "Y": ["#.#", "#.#", ".#.", ".#.", ".#."],
    "Z": ["####", "..#.", ".#..", "#...", "####"],
    "[": ["##", "#.", "#.", "#.", "##"],
    "\\": ["#...", "#...", ".#..", "..#.", "...#"],
    "]": ["##", ".#", ".#", ".#", "##"],
    "^": [".#.", "#.#", "...", "...", "..."],
    "_": ["....", "....", "....", "....", "####"],
}


def patch(design):
    """One glyph as a Doom patch: a column of box around the ink, with one column
    of box after it as the gap to the next glyph."""
    width = len(design[0])
    # Screen columns 0..width, the last one the gap, in source columns.
    source_w = COLS[width] + 1
    cols = []
    for sx in range(source_w):
        # A source column nobody sees copies the one before it, so a glyph a column
        # wider or narrower than planned still has its strokes.
        dx = max(i for i, c in enumerate(COLS) if c <= sx)
        column = [BOX] * HEIGHT
        for dy in range(5):
            if dx < width and design[dy][dx] == "#":
                column[1 + 2 * dy] = column[2 + 2 * dy] = INK
        cols.append(column)

    head = struct.pack("<hhhh", source_w, HEIGHT, 0, 0)
    offsets = []
    body = b""
    base = 8 + 4 * source_w
    for column in cols:
        offsets.append(base + len(body))
        # One post from the top: topdelta, length, a pad byte, the pixels, a pad byte.
        body += bytes([0, HEIGHT, 0]) + bytes(column) + bytes([0, 255])
    return head + struct.pack("<%di" % source_w, *offsets) + body


def wad(lumps):
    data = b""
    directory = b""
    pos = 12
    for name, blob in lumps:
        directory += struct.pack("<ii8s", pos + len(data), len(blob), name.encode())
        data += blob
    return struct.pack("<4sii", b"PWAD", len(lumps), pos + len(data)) + data + directory


# Overrides only: the engine starts from its own table and a key left out keeps
# its colour. 3 is grey (the numbering is in dsda-doom.wad's own DSDATC).
COLOURS = """map_totals_label 3
menu_label 3
"""


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    lumps = [("STCFN%03d" % ord(c), patch(GLYPHS[c])) for c in sorted(GLYPHS)]
    lumps.append(("DSDATC", COLOURS.encode()))
    with open(sys.argv[1], "wb") as f:
        f.write(wad(lumps))


if __name__ == "__main__":
    main()
