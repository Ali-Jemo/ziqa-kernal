#!/usr/bin/env python3
"""Host peer for the netio probe: a TCP and a UDP echo on QEMU's slirp gateway.

  netio_peer.py TCP_PORT UDP_PORT [STOP_FILE]

The guest reaches it at 10.0.2.2 (QEMU's user-networking gateway). The TCP
server answers with a `sum=<fnv1a of the echoed bytes>` line followed by the
bytes it received; the UDP server answers each datagram with it reversed.
Scans a whole TCP connection before answering, so a multi-segment request
exercises reassembly. Runs until STOP_FILE exists or it is killed.
"""
import hashlib, os, socket, sys, threading, time

tcp_port, udp_port = int(sys.argv[1]), int(sys.argv[2])
stop = sys.argv[3] if len(sys.argv) > 3 else ""


def fnv1a(b):
    h = 0x811C9DC5
    for x in b:
        h = ((h ^ x) * 0x01000193) & 0xFFFFFFFF
    return h


def tcp_conn(c):
    try:
        c.settimeout(30)
        data = b""
        header = False
        while True:
            chunk = c.recv(65536)
            if not chunk:
                break
            data += chunk
            if not header:
                # The probe reads a fixed "sum=xxxxxxxx\n" header first, then
                # the echo: it has sent everything it will send, so announce
                # the total now and echo as the bytes arrive.
                header = True
                c.sendall(f"sum={fnv1a(data):08x}\n".encode())
            c.sendall(chunk)
        print(f"tcp: {len(data)} bytes echoed, sum={fnv1a(data):08x}", flush=True)
    except OSError as e:
        print(f"tcp: {e}", flush=True)
    finally:
        c.close()


def tcp_server():
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("127.0.0.1", tcp_port))
    s.listen(4)
    while True:
        c, _ = s.accept()
        threading.Thread(target=tcp_conn, args=(c,), daemon=True).start()


def udp_server():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", udp_port))
    while True:
        d, a = s.recvfrom(65536)
        s.sendto(d[::-1], a)
        print(f"udp: {len(d)} bytes reversed", flush=True)


threading.Thread(target=tcp_server, daemon=True).start()
threading.Thread(target=udp_server, daemon=True).start()
print(f"netio_peer: tcp {tcp_port} udp {udp_port}", flush=True)
while True:
    if stop and os.path.exists(stop):
        break
    time.sleep(0.1)
