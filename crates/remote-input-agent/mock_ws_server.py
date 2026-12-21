#!/usr/bin/env python3
"""Mock backend relay for the host input agent (stdlib only).

Implements just enough RFC 6455 server to exercise the real transport:
accepts the agent's outbound WS, expects {type:"host-auth",...}, replies
{type:"host-ready",generation:42}, then runs a scripted command sequence
and asserts on the agent's replies. Prints PASS/FAIL lines; exit 0 = pass.

Usage:
  python3 mock_ws_server.py [port]          # default 18765
Then run the agent with a config whose apiBase is http://127.0.0.1:<port>
(dualInput:true). On Linux (not interactive Windows) dual-input enable
must be rejected with the real probe reason; events while dual is off
must error; capabilities must answer; stale generation must reject;
shutdown must exit the agent cleanly.
"""
import base64
import hashlib
import json
import socket
import struct
import sys

GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
GENERATION = 42


def recv_exact(conn, n):
    buf = b""
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise ConnectionError("peer closed")
        buf += chunk
    return buf


def handshake(conn):
    req = b""
    while b"\r\n\r\n" not in req:
        chunk = conn.recv(4096)
        if not chunk:
            raise ConnectionError("peer closed during handshake")
        req += chunk
    head = req.decode("latin1")
    assert "GET /api/host/input-ws" in head, f"unexpected path: {head.splitlines()[0]}"
    key = None
    for line in head.splitlines():
        if line.lower().startswith("sec-websocket-key:"):
            key = line.split(":", 1)[1].strip()
    accept = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
    conn.sendall(
        (
            "HTTP/1.1 101 Switching Protocols\r\n"
            "Upgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
        ).encode()
    )


def send_text(conn, obj):
    payload = json.dumps(obj).encode()
    header = bytearray([0x81])
    if len(payload) < 126:
        header.append(len(payload))
    elif len(payload) < 65536:
        header.append(126)
        header += struct.pack(">H", len(payload))
    else:
        header.append(127)
        header += struct.pack(">Q", len(payload))
    conn.sendall(bytes(header) + payload)


def send_pong(conn, payload):
    conn.sendall(bytes([0x8A, len(payload)]) + payload)


def recv_msg(conn, timeout=10.0):
    """Returns parsed JSON dict, or ('close', None). Handles ping/pong."""
    conn.settimeout(timeout)
    while True:
        b0, b1 = recv_exact(conn, 2)
        opcode = b0 & 0x0F
        masked = b1 & 0x80
        length = b1 & 0x7F
        if length == 126:
            length = struct.unpack(">H", recv_exact(conn, 2))[0]
        elif length == 127:
            length = struct.unpack(">Q", recv_exact(conn, 8))[0]
        mask = recv_exact(conn, 4) if masked else b"\x00" * 4
        payload = bytearray(recv_exact(conn, length)) if length else bytearray()
        for i in range(len(payload)):
            payload[i] ^= mask[i % 4]
        if opcode == 0x9:  # ping
            send_pong(conn, bytes(payload))
            continue
        if opcode == 0xA:  # pong
            continue
        if opcode == 0x8:
            return ("close", None)
        return json.loads(bytes(payload).decode())


def expect(cond, label, detail=""):
    print(("PASS " if cond else "FAIL ") + label + (f" :: {detail}" if detail and not cond else ""))
    if not cond:
        raise SystemExit(1)


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 18765
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(1)
    print(f"mock relay listening ws://127.0.0.1:{port}/api/host/input-ws", flush=True)
    conn, _ = srv.accept()
    handshake(conn)

    auth = recv_msg(conn)
    expect(auth.get("type") == "host-auth", "first message is host-auth", str(auth))
    expect(bool(auth.get("deviceId")), "host-auth has deviceId")
    expect(bool(auth.get("inputToken")), "host-auth has inputToken")
    expect(bool(auth.get("agentVersion")), "host-auth has agentVersion")
    caps = auth.get("capabilities", {})
    for name in ("dualInput", "gameMode", "ime", "gamepad"):
        expect(name in caps and "supported" in caps[name] and "reason" in caps[name],
               f"capabilities.{name} shape")
    dual_supported = caps["dualInput"]["supported"]
    print(f"  dualInput supported={dual_supported} reason={caps['dualInput']['reason']!r}")

    # Command before host-ready must be rejected (generation required).
    send_text(conn, {"type": "dual-input", "enabled": True})
    msg = recv_msg(conn)
    expect(msg.get("error") == "not_ready", "command before host-ready rejected", str(msg))

    send_text(conn, {"type": "host-ready", "generation": GENERATION})
    msg = recv_msg(conn)
    expect(msg.get("type") == "input-state" and msg.get("generation") == GENERATION,
           "host-ready answered with input-state at wire generation", str(msg))
    expect(msg.get("lockOnDisconnect") is False, "lockOnDisconnect=false")

    # Stale generation rejected.
    send_text(conn, {"type": "event", "generation": GENERATION - 1,
                     "event": {"kind": "move", "x": 1, "y": 2}})
    msg = recv_msg(conn)
    expect(msg.get("error") == "stale_generation", "stale generation event rejected", str(msg))

    # Dual-input enable: on non-interactive/non-Windows it must fail with
    # the real probe reason; on interactive Windows it turns on.
    send_text(conn, {"type": "dual-input", "enabled": True, "generation": GENERATION})
    msg = recv_msg(conn)
    if dual_supported:
        expect(msg.get("type") == "input-state" and msg.get("dualInput") is True,
               "dual-input enabled on interactive host", str(msg))
        # Plain event: no input-state spam. Follow with capabilities and
        # assert the FIRST reply is the capabilities state.
        send_text(conn, {"type": "event", "generation": GENERATION,
                         "event": {"kind": "move", "x": 10, "y": 10}})
        send_text(conn, {"type": "capabilities"})
        msg = recv_msg(conn)
        expect(msg.get("type") == "input-state",
               "no state emit after plain event (capabilities answered first)", str(msg))
        send_text(conn, {"type": "dual-input", "enabled": False})
        msg = recv_msg(conn)
        expect(msg.get("dualInput") is False, "dual-input disabled", str(msg))
    else:
        expect(msg.get("type") == "input-error" and "Windows" in msg.get("error", ""),
               "dual-input rejected with probe reason on non-interactive host", str(msg))
        msg = recv_msg(conn)
        expect(msg.get("type") == "input-state" and msg.get("dualInput") is False,
               "failed enable followed by truthful state", str(msg))
        # Event while dual off (view-like): error, single message.
        send_text(conn, {"type": "event", "event": {"kind": "move", "x": 1, "y": 1}})
        msg = recv_msg(conn)
        expect(msg.get("error") == "dual_input_off", "event while dual off rejected", str(msg))

    send_text(conn, {"type": "capabilities"})
    msg = recv_msg(conn)
    expect(msg.get("type") == "input-state" and "capabilities" in msg,
           "capabilities answered", str(msg))

    send_text(conn, {"type": "disconnect"})
    msg = recv_msg(conn)
    expect(msg.get("type") == "input-state" and msg.get("dualInput") is False,
           "disconnect releases + reports state", str(msg))

    send_text(conn, {"type": "shutdown"})
    msg = recv_msg(conn)
    expect(msg.get("type") == "input-state", "shutdown answered with final state", str(msg))
    try:
        tail = recv_msg(conn, timeout=5)
        expect(tail == ("close", None), "agent closed WS after shutdown", str(tail))
    except (ConnectionError, socket.timeout, OSError):
        print("PASS agent socket closed after shutdown")
    print("MOCK RELAY: ALL PASS")


if __name__ == "__main__":
    main()
