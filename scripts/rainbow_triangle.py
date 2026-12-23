#!/usr/bin/env python3
"""Visual tests for ANSI truecolor backgrounds and Unicode half blocks."""

import argparse
import colorsys
import math
import shutil


def triangle(x, y, radius):
    if abs(x) > y or y > radius:
        return None
    # Keep the brightest channel at full intensity.
    weights = (2 * (radius - y), y - x, y + x)
    peak = max(weights)
    return tuple(round(255 * weight / peak) for weight in weights)


def wheel(x, y, radius):
    y = radius - y
    saturation = math.hypot(x, y) / radius
    if saturation > 1:
        return None
    hue = math.atan2(y, x) / math.tau % 1
    return tuple(round(255 * c) for c in colorsys.hsv_to_rgb(hue, saturation, 1))


def color(layer, rgb):
    red, green, blue = rgb
    return f"\033[{layer};2;{red};{green};{blue}m"


def half_block(top, bottom):
    if top is None:
        return "\033[49m" + (color(38, bottom) + "▄" if bottom else " ")
    background = color(48, bottom) if bottom else "\033[49m"
    return color(38, top) + background + "▀"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", nargs="?", choices=("triangle", "half", "wheel"),
                        default="triangle")
    args = parser.parse_args()
    columns, lines = shutil.get_terminal_size()
    height = min(lines - 2, columns // 2)
    if height < 2:
        raise SystemExit("Please resize the terminal to at least 4 columns and 4 rows.")

    radius = height - 1
    for row in range(height):
        cells = []
        width = radius if args.mode == "wheel" else row
        for x in range(-width, width + 1):
            if args.mode == "triangle":
                cells.append(color(48, triangle(x, row, radius)) + " ")
                continue
            if args.mode == "wheel":
                top = wheel(x, 2 * row, radius)
                bottom = wheel(x, 2 * row + 1, radius)
            else:
                top = triangle(2 * x, 2 * row, 2 * radius)
                bottom = triangle(2 * x, 2 * row + 1, 2 * radius)
            cells.append(half_block(top, bottom))
        padding = " " * ((columns - 1) // 2 - width)
        print(padding + "".join(cells) + "\033[0m")


if __name__ == "__main__":
    main()
