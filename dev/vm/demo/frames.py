"""frames.py VCAP MARKS FPS: replays a vnc-capture.py log as raw BGRX frames at FPS on stdout.

MARKS has one "NANOSECONDS LABEL" line per mark, on the capture's clock. The output runs from
"start" to "end". Time between "hold" and "go" plays as recorded. Time between "cut" and
"keep" is dropped. Anywhere else a still screen lasts at most GAP seconds, which trims the
waits for ssh and QMP. A "scene NAME" mark prints when the scene starts in the output.
"""

import struct
import sys

GAP = 0.15


def read_index(path):
    index = []
    with open(path, "rb") as f:
        magic, width, height = struct.unpack("<4sHH", f.read(8))
        if magic != b"VCAP":
            raise SystemExit(f"{path} is not a capture")
        while True:
            head = f.read(10)
            if len(head) < 10:
                break
            ns, count = struct.unpack("<QH", head)
            index.append((ns, f.tell() - 10))
            for _ in range(count):
                _, _, w, h = struct.unpack("<HHHH", f.read(8))
                f.seek(w * h * 4, 1)
    return width, height, index


def read_marks(path):
    marks = []
    with open(path) as f:
        for line in f:
            ns, label = line.split(maxsplit=1)
            marks.append((int(ns), label.strip()))
    return marks


def spans(marks, opener, closer):
    out, begin = [], None
    for ns, label in marks:
        if label == opener:
            begin = ns
        elif label == closer and begin is not None:
            out.append((begin, ns))
            begin = None
    return out


def subtract(interval, holes):
    pieces = [interval]
    for hole_a, hole_b in holes:
        next_pieces = []
        for a, b in pieces:
            if hole_b <= a or hole_a >= b:
                next_pieces.append((a, b))
                continue
            if a < hole_a:
                next_pieces.append((a, hole_a))
            if hole_b < b:
                next_pieces.append((hole_b, b))
        pieces = next_pieces
    return pieces


def main():
    if len(sys.argv) != 4:
        raise SystemExit(__doc__)
    width, height, index = read_index(sys.argv[1])
    marks = read_marks(sys.argv[2])
    fps = float(sys.argv[3])
    named = {label: ns for ns, label in marks}
    start, end = named["start"], named["end"]
    holds = spans(marks, "hold", "go")
    cuts = spans(marks, "cut", "keep")

    removed = [(max(a, start), min(b, end)) for a, b in cuts if b > start and a < end]
    times = [start] + [ns for ns, _ in index if start < ns < end] + [end]
    gap = int(GAP * 1e9)
    for a, b in zip(times, times[1:]):
        if b - a > gap:
            removed.extend(subtract((a + gap, b), holds + cuts))
    removed.sort()

    def out_time(ns):
        lost = sum(min(b, ns) - a for a, b in removed if a < ns)
        return (ns - start - lost) / 1e9

    duration = out_time(end)
    for ns, label in marks:
        if label.startswith("scene ") and start <= ns < end:
            print(f"{out_time(ns):6.2f} s  {label[6:]}", file=sys.stderr)
    frame = bytearray(width * height * 4)
    stride = width * 4
    stdout = sys.stdout.buffer
    frames = 0
    with open(sys.argv[1], "rb") as f:
        pending = 0
        for tick in range(int(duration * fps) + 1):
            now = tick / fps
            while pending < len(index) and (index[pending][0] <= start or out_time(index[pending][0]) <= now):
                f.seek(index[pending][1])
                _, count = struct.unpack("<QH", f.read(10))
                for _ in range(count):
                    x, y, w, h = struct.unpack("<HHHH", f.read(8))
                    data = f.read(w * h * 4)
                    row = w * 4
                    if x == 0 and w == width:
                        frame[y * stride:(y + h) * stride] = data
                    else:
                        for r in range(h):
                            at = (y + r) * stride + x * 4
                            frame[at:at + row] = data[r * row:(r + 1) * row]
                pending += 1
            stdout.write(frame)
            frames += 1
    print(f"{frames} frames, {duration:.2f} s from {(end - start) / 1e9:.2f} s recorded", file=sys.stderr)


if __name__ == "__main__":
    main()
