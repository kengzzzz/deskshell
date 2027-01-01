"""pointer.py QMP_SOCKET WIDTH HEIGHT STEP...: moves the guest pointer like a hand.

Steps: at:X,Y  to:X,Y:MS  curve:X1,Y1:X2,Y2:X,Y:MS  down  up  click  key:QCODE  wait:MS
"at" only says where the pointer is. A move starts where the last one ended, and a curve is a
cubic Bezier with two control points.
"""

import bisect
import json
import math
import socket
import sys
import time

RATE = 90
SAMPLES = 400


def point(text):
    x, y = text.split(",")
    return float(x), float(y)


def bezier(a, b, c, d, t):
    u = 1 - t
    weights = (u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t)
    return tuple(sum(w * p for w, p in zip(weights, axis)) for axis in zip(a, b, c, d))


def reach(t):
    # The minimum jerk curve of a reaching hand: slow, fast, slow.
    return t * t * t * (10 - 15 * t + 6 * t * t)


def glide(t):
    # Already moving at the start and still moving at the end, so a drag has no pause.
    def smooth(u):
        return u * u * (3 - 2 * u)

    low = smooth(0.08)
    return (smooth(0.08 + 0.84 * t) - low) / (1 - 2 * low)


class Pointer:
    def __init__(self, path, width, height):
        self.size = (width, height)
        self.at = None
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(10)
        sock.connect(path)
        self.file = sock.makefile("rw", encoding="utf-8")
        self.file.readline()
        self.call("qmp_capabilities")

    def call(self, name, args=None):
        msg = {"execute": name}
        if args is not None:
            msg["arguments"] = args
        self.file.write(json.dumps(msg) + "\n")
        self.file.flush()
        while True:
            reply = json.loads(self.file.readline())
            if "error" in reply:
                raise SystemExit(f"QMP {name}: {reply['error']}")
            if "return" in reply:
                return

    def put(self, x, y):
        self.at = (x, y)
        self.call("input-send-event", {"events": [
            {"type": "abs", "data": {"axis": axis, "value": round(value / size * 32767)}}
            for axis, value, size in zip("xy", (x, y), self.size)
        ]})

    def button(self, down):
        self.call("input-send-event", {"events": [{"type": "btn", "data": {"down": down, "button": "left"}}]})

    def curve(self, c1, c2, end, ms, ease):
        points = [bezier(self.at, c1, c2, end, i / SAMPLES) for i in range(SAMPLES + 1)]
        travelled = [0.0]
        for a, b in zip(points, points[1:]):
            travelled.append(travelled[-1] + math.dist(a, b))
        begin = time.monotonic()
        t = 0.0
        while t < 1.0:
            time.sleep(1 / RATE)
            t = min((time.monotonic() - begin) * 1000 / ms, 1.0)
            way = ease(t) * travelled[-1]
            self.put(*points[min(bisect.bisect_left(travelled, way), SAMPLES)])

    def step(self, text):
        kind, *args = text.split(":")
        if kind == "at":
            self.at = point(args[0])
        elif kind == "to":
            (x0, y0), (x, y) = self.at, point(args[0])
            # A hand never goes quite straight.
            bend = (0.06 * (y0 - y), 0.06 * (x - x0))
            c1 = (x0 + (x - x0) / 3 + bend[0], y0 + (y - y0) / 3 + bend[1])
            c2 = (x - (x - x0) / 3 + bend[0], y - (y - y0) / 3 + bend[1])
            self.curve(c1, c2, (x, y), float(args[1]), reach)
        elif kind == "curve":
            self.curve(*map(point, args[:3]), float(args[3]), glide)
        elif kind == "down":
            self.button(True)
        elif kind == "up":
            self.button(False)
        elif kind == "click":
            self.button(True)
            time.sleep(0.07)
            self.button(False)
        elif kind == "key":
            self.call("send-key", {"keys": [{"type": "qcode", "data": args[0]}], "hold-time": 15})
        elif kind == "wait":
            time.sleep(float(args[0]) / 1000)
        else:
            raise SystemExit(f"unknown step {text!r}")


def main():
    if len(sys.argv) < 5:
        raise SystemExit(__doc__)
    pointer = Pointer(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]))
    for text in sys.argv[4:]:
        pointer.step(text)


if __name__ == "__main__":
    main()
