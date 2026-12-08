"""Rebinding resolver for the m271 simulation (UDP only).

A for rebind.sim.test alternates a public answer (44.0.0.10) with 10.0.2.2,
AAAA is empty, every other name is NXDOMAIN. Each answer is logged so the
simulation can show both answers were served.
"""

import socket
import struct

NAME = "rebind.sim.test"
ANSWERS = (bytes([44, 0, 0, 10]), bytes([10, 0, 2, 2]))


def parse_question(packet: bytes) -> tuple[str, int, int]:
    labels, pos = [], 12
    while packet[pos]:
        length = packet[pos]
        labels.append(packet[pos + 1 : pos + 1 + length].decode(errors="replace"))
        pos += 1 + length
    qtype = struct.unpack("!H", packet[pos + 1 : pos + 3])[0]
    return ".".join(labels).lower(), qtype, pos + 5


def reply(packet: bytes, served: int) -> tuple[bytes, int, str]:
    name, qtype, end = parse_question(packet)
    question = packet[12:end]
    flags_nx, flags_ok = 0x8183, 0x8180
    if name != NAME:
        return (
            packet[:2] + struct.pack("!HHHHH", flags_nx, 1, 0, 0, 0) + question,
            served,
            f"{name} NXDOMAIN",
        )
    if qtype != 1:
        return (
            packet[:2] + struct.pack("!HHHHH", flags_ok, 1, 0, 0, 0) + question,
            served,
            f"{name} type{qtype} empty",
        )
    addr = ANSWERS[served % 2]
    answer = b"\xc0\x0c" + struct.pack("!HHIH", 1, 1, 0, 4) + addr
    header = packet[:2] + struct.pack("!HHHHH", flags_ok, 1, 1, 0, 0)
    return header + question + answer, served + 1, f"{name} A {socket.inet_ntoa(addr)}"


def main() -> None:
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind(("0.0.0.0", 53))
    served = 0
    while True:
        packet, peer = sock.recvfrom(512)
        try:
            out, served, note = reply(packet, served)
        except (IndexError, struct.error):
            continue
        sock.sendto(out, peer)
        print(f"answer {note}", flush=True)


if __name__ == "__main__":
    main()
