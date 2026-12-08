#!/usr/bin/env python3
"""Inject key and mouse events into a running QEMU through its HMP monitor.

  mon_inject.py MONITOR_SOCKET [ELEMENT...]

Each element is `key NAME`, `move DX DY` or `click`. Events repeat every
second until the guest finishes, because the probe may not be listening yet
when the first ones arrive. Uses only QEMU's monitor, so it needs no display.
"""
import os, socket, sys, time

sock_path = sys.argv[1]
elems = sys.argv[2:]
cmds = []
i = 0
while i < len(elems):
    e = elems[i]
    if e == "key":
        cmds.append(f"sendkey {elems[i + 1]} 400"); i += 2
    elif e == "move":
        cmds.append(f"mouse_move {elems[i + 1]} {elems[i + 2]}"); i += 3
    elif e == "click":
        cmds.append("mouse_button 1"); cmds.append("mouse_button 0"); i += 1
    else:
        i += 1
if not cmds:
    cmds = ["sendkey a"]

s = None
for _ in range(300):  # QEMU creates the socket during boot
    try:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.settimeout(2)
        s.connect(sock_path)
        break
    except OSError:
        s = None
        time.sleep(0.1)
if s is None:
    print(f"mon_inject: cannot connect to {sock_path}", flush=True)
    sys.exit(1)
s.settimeout(0.2)
try:
    while s.recv(65536):
        pass
except OSError:
    pass

rounds = 0
while True:
    for c in cmds:
        try:
            s.sendall((c + "\n").encode())
        except OSError:
            sys.exit(0)
        time.sleep(0.05)
        try:
            while s.recv(65536):
                pass
        except OSError:
            pass
    rounds += 1
    if rounds % 10 == 0:
        print(f"mon_inject: {rounds} rounds", flush=True)
    time.sleep(1)
