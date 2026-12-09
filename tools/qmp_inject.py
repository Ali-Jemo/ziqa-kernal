#!/usr/bin/env python3
"""Inject key and mouse events into a running QEMU through QMP.

  qmp_inject.py QMP_SOCKET [ELEMENT...]

Each element is `key NAME`, `move DX DY` or `click`. Rounds repeat until the
guest finishes, because the probe may not be listening yet when the first
ones arrive. Uses QMP `input-send-event` with no `device`: the event is
delivered to every registered input handler, which includes the USB HID
keyboard/mouse the evdev probe reads. Requires the VM to have a console
(`-vnc unix:...`) so input has somewhere to land.
"""
import json, socket, sys, time

sock_path = sys.argv[1]
elems = sys.argv[2:]

# A round is a list of steps; each step is (events, hold_seconds).
def build_rounds(elems):
    rounds = []
    cur = []
    i = 0
    while i < len(elems):
        e = elems[i]
        if e == "key":
            k = {"type": "qcode", "data": elems[i + 1]}
            cur.append([{"type": "key", "data": {"key": k, "down": True}},
                        {"type": "key", "data": {"key": k, "down": False}}])
            i += 2
        elif e == "move":
            cur.append([{"type": "rel", "data": {"axis": "x", "value": int(elems[i + 1])}},
                        {"type": "rel", "data": {"axis": "y", "value": int(elems[i + 2])}}])
            i += 3
        elif e == "click":
            # Held between two send_events calls: a down+up inside one HID
            # report coalesces into no change and the button event is lost.
            cur.append(([{"type": "btn", "data": {"button": "left", "down": True}}], 1.0))
            cur.append(([{"type": "btn", "data": {"button": "left", "down": False}}], 0.0))
            i += 1
        else:
            i += 1
    if cur:
        rounds.append(cur)
    return rounds or [[
        ([{"type": "key", "data": {"key": {"type": "qcode", "data": "a"}, "down": True}}], 0.0),
        ([{"type": "key", "data": {"key": {"type": "qcode", "data": "a"}, "down": False}}], 0.0),
    ]]

ROUNDS = build_rounds(elems)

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
    print(f"qmp_inject: cannot connect to {sock_path}", flush=True)
    sys.exit(1)
f = s.makefile("rw")
f.readline()  # QMP greeting
f.write(json.dumps({"execute": "qmp_capabilities"}) + "\n")
f.flush()
f.readline()

def send_events(evs):
    f.write(json.dumps({"execute": "input-send-event",
                        "arguments": {"events": evs}}) + "\n")
    f.flush()
    # Read until this command's response (QMP may interleave events).
    while True:
        line = f.readline()
        if not line:
            return False
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if "return" in msg:
            return True
        if "error" in msg:
            print(f"qmp_inject: {msg['error']}", flush=True)
            return False

n = 0
while True:
    for step in ROUNDS[n % len(ROUNDS)]:
        evs, hold = step if isinstance(step, tuple) else (step, 0.0)
        if not send_events(evs):
            sys.exit(1)
        if hold:
            time.sleep(hold)
        time.sleep(0.05)
    n += 1
    if n % 10 == 0:
        print(f"qmp_inject: {n} rounds", flush=True)
    time.sleep(0.5)
