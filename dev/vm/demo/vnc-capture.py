"""vnc-capture.py PORT OUT: logs a guest's wayvnc updates with host timestamps until SIGTERM or SIGINT.

OUT gets a header (width, height) and then one record per framebuffer update: the wall clock time
in ns and the changed rectangles as raw BGRX pixels. frames.py replays it.
"""

import signal
import socket
import struct
import sys
import time

RAW = 0
DESKTOP_SIZE = -223


def recv_exact(sock, n):
    buf = bytearray(n)
    view = memoryview(buf)
    got = 0
    while got < n:
        k = sock.recv_into(view[got:], n - got)
        if k == 0:
            raise EOFError("server closed the connection")
        got += k
    return bytes(buf)


def handshake(sock):
    recv_exact(sock, 12)
    sock.sendall(b"RFB 003.008\n")
    count = recv_exact(sock, 1)[0]
    if count == 0:
        raise SystemExit("server refused: " + recv_exact(sock, struct.unpack(">I", recv_exact(sock, 4))[0]).decode())
    if 1 not in recv_exact(sock, count):
        raise SystemExit("server needs a password")
    sock.sendall(b"\x01")
    if struct.unpack(">I", recv_exact(sock, 4))[0] != 0:
        raise SystemExit("security handshake failed")
    sock.sendall(b"\x01")
    width, height = struct.unpack(">HH", recv_exact(sock, 4))
    recv_exact(sock, 16)
    recv_exact(sock, struct.unpack(">I", recv_exact(sock, 4))[0])
    # 32 bpp little endian with red at bit 16, so the bytes are B, G, R, X.
    sock.sendall(struct.pack(">B3xBBBBHHHBBB3x", 0, 32, 24, 0, 1, 255, 255, 255, 16, 8, 0))
    sock.sendall(struct.pack(">BxHii", 2, 2, RAW, DESKTOP_SIZE))
    return width, height


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    port, out_path = int(sys.argv[1]), sys.argv[2]
    stop = []
    signal.signal(signal.SIGTERM, lambda *_: stop.append(1))
    signal.signal(signal.SIGINT, lambda *_: stop.append(1))
    sock = socket.create_connection(("127.0.0.1", port), timeout=10)
    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    sock.settimeout(1)
    width, height = handshake(sock)
    updates = 0
    with open(out_path, "wb") as out:
        out.write(struct.pack("<4sHH", b"VCAP", width, height))
        sock.sendall(struct.pack(">BBHHHH", 3, 0, 0, 0, width, height))
        while not stop:
            try:
                kind = recv_exact(sock, 1)[0]
            except (socket.timeout, TimeoutError):
                continue
            except EOFError:
                if stop:
                    break
                raise
            sock.settimeout(None)
            if kind == 0:
                count = struct.unpack(">xH", recv_exact(sock, 3))[0]
                rects = []
                for _ in range(count):
                    x, y, w, h, enc = struct.unpack(">HHHHi", recv_exact(sock, 12))
                    if enc == RAW:
                        rects.append((x, y, w, h, recv_exact(sock, w * h * 4)))
                    elif enc == DESKTOP_SIZE:
                        raise SystemExit(f"the guest output changed size to {w}x{h}")
                    else:
                        raise SystemExit(f"unexpected encoding {enc}")
                now = time.time_ns()
                sock.sendall(struct.pack(">BBHHHH", 3, 1, 0, 0, width, height))
                out.write(struct.pack("<QH", now, len(rects)))
                for x, y, w, h, data in rects:
                    out.write(struct.pack("<HHHH", x, y, w, h))
                    out.write(data)
                updates += 1
            elif kind == 2:
                pass
            elif kind == 3:
                recv_exact(sock, struct.unpack(">3xI", recv_exact(sock, 7))[0])
            else:
                raise SystemExit(f"unexpected message {kind}")
            sock.settimeout(1)
    print(f"{updates} updates", file=sys.stderr)


if __name__ == "__main__":
    main()
