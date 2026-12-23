#!/usr/bin/env python3
"""Render a rotating RGB wireframe cube in a terminal."""
import argparse
import math
import shutil
import sys
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frames", type=int, help="stop after this many frames")
    args = parser.parse_args()
    if args.frames is not None and args.frames < 1:
        parser.error("--frames must be positive")
    width, height = shutil.get_terminal_size()
    if width < 12 or height < 8:
        raise SystemExit("Resize the terminal to at least 12 columns by 8 rows.")

    points = [(x, y, z) for z in (-1, 1) for y in (-1, 1) for x in (-1, 1)]
    edges = [(i, j) for i, a in enumerate(points) for j, b in enumerate(points)
             if j > i and sum(a[k] != b[k] for k in range(3)) == 1]
    palette = ((255, 40, 40), (255, 180, 30), (30, 255, 80),
               (30, 180, 255), (100, 50, 255), (255, 40, 200))
    try:
        print("\033[?1049h\033[?25l", end="", flush=True)
        frame = 0
        while args.frames is None or frame < args.frames:
            width, lines = shutil.get_terminal_size()
            if width < 12 or lines < 8:
                break
            height = lines - 1
            ax, ay, az = frame * .035, frame * .027, frame * .019
            projected = []
            for x, y, z in points:
                y, z = y * math.cos(ax) - z * math.sin(ax), y * math.sin(ax) + z * math.cos(ax)
                x, z = x * math.cos(ay) + z * math.sin(ay), -x * math.sin(ay) + z * math.cos(ay)
                x, y = x * math.cos(az) - y * math.sin(az), x * math.sin(az) + y * math.cos(az)
                scale = min(width / 3, height * 0.65) / (2.8 + z * .35)
                projected.append((round(width / 2 + x * scale * 2), round(height / 2 + y * scale)))
            canvas = [[' ' for _ in range(width)] for _ in range(height)]
            for edge_no, (a, b) in enumerate(edges):
                (x0, y0), (x1, y1) = projected[a], projected[b]
                steps = max(abs(x1 - x0), abs(y1 - y0), 1)
                c0, c1 = palette[edge_no % 6], palette[(edge_no + 1) % 6]
                for n in range(steps + 1):
                    t = n / steps
                    x = round(x0 + (x1 - x0) * t)
                    y = round(y0 + (y1 - y0) * t)
                    if 0 <= x < width and 0 <= y < height:
                        rgb = tuple(round(u + (v - u) * t) for u, v in zip(c0, c1))
                        canvas[y][x] = f"\033[38;2;{rgb[0]};{rgb[1]};{rgb[2]}m█\033[0m"
            rows = ["".join(row) for row in canvas]
            rows.append(f"Frame {frame + 1}  Ctrl+C to exit"[:width].ljust(width))
            sys.stdout.write("\033[H" + "\r\n".join(rows))
            sys.stdout.flush()
            frame += 1
            time.sleep(.04)
    except KeyboardInterrupt:
        pass
    finally:
        print("\033[0m\033[?25h\033[?1049l", end="", flush=True)


if __name__ == "__main__":
    main()
