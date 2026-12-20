"""Wire format probe for the SubwaySim 2 native `Network` module.

Usage (same PC as the game):
  1. Start the game with the multiplayer mod, press Ctrl+Shift+P (main menu is fine).
  2. Find the game's UDP port: Network.startServer opens a RANDOM local port (the number
     passed to it is only the broadcast target). PowerShell:
       Get-NetUDPEndpoint -OwningProcess (Get-Process SubwaySim2-Win64-Shipping).Id
     (ignore 11111, that one belongs to the game itself)
     python wire_probe.py --port <that port>
     Sends PROBE_RAW packets to the game's port from UDP port 47821, every 2 s,
     in four variants (first payload byte = variant):
       01  with length byte, to 127.0.0.1
       02  with length byte, to this PC's LAN address
       03  without length byte, to 127.0.0.1
       04  without length byte, to the LAN address
     The game logs each one that arrives ('Wire probe: PROBE_RAW ...') and answers with a
     PROBE and a PROBE_LONG packet. The tool prints and decodes every answer.

  python wire_probe.py --sniff
     Only listens on UDP 47820 (shared with SO_REUSEADDR) for the game's broadcasts,
     which the game sends each time Ctrl+Shift+P is pressed. Don't combine with the
     normal mode: a second socket on 47820 can steal the packets meant for the game.

  --host <ip>  send only to this address (game on another PC).

Standard library only.
"""
import argparse, socket, struct, sys, time

HEADER = 180
PROBE_RAW = 90
PROBE = 91
PROBE_LONG = 92


def hexdump(data, limit=None):
    shown = data if limit is None else data[:limit]
    lines = []
    for off in range(0, len(shown), 16):
        chunk = shown[off:off + 16]
        hexpart = " ".join(f"{b:02X}" for b in chunk)
        text = "".join(chr(b) if 32 <= b < 127 else "." for b in chunk)
        lines.append(f"  {off:04X}  {hexpart:<48}  {text}")
    if limit is not None and len(data) > limit:
        lines.append(f"  ... ({len(data) - limit} more bytes)")
        tail = data[-8:]
        lines.append(f"  last 8 bytes: {' '.join(f'{b:02X}' for b in tail)}")
    return "\n".join(lines)


def find_header(data):
    """Offset of our header byte (180) followed by a probe type, i.e. the framing length."""
    for i in range(0, min(4, len(data) - 1)):
        if data[i] == HEADER and data[i + 1] in (PROBE, PROBE_LONG, PROBE_RAW):
            return i
    return None


def report(data, addr):
    print(f"\nPacket from {addr[0]}:{addr[1]}, {len(data)} bytes")
    h = find_header(data)
    if h is None:
        print(hexdump(data, 64))
        return None
    prefix = data[:h]
    msg_type = data[h + 1]
    name = {PROBE: "PROBE", PROBE_LONG: "PROBE_LONG", PROBE_RAW: "PROBE_RAW"}[msg_type]
    rest = len(data) - h
    print(f"  type {name}; {h} byte(s) before the header: {prefix.hex(' ').upper() or '-'}")
    if h:
        val_le = int.from_bytes(prefix, "little")
        val_be = int.from_bytes(prefix, "big")
        print(f"  prefix as little endian = {val_le}, big endian = {val_be}; bytes after the prefix = {rest}")
    print(hexdump(data, 48 if msg_type == PROBE_LONG else None))
    return msg_type


def lan_address():
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("10.255.255.255", 1))   # no packet is sent for UDP connect
        ip = s.getsockname()[0]
        s.close()
        return ip
    except OSError:
        return None


def build_variants(hosts):
    payload_tail = bytes([0x02, 0x03, 0xFA, 0xFF, 0x41, 0x42, 0x00])
    variants = []
    for framed in (True, False):
        for host_index, host in enumerate(hosts):
            variant = (1 if framed else 3) + host_index
            body = bytes([HEADER, PROBE_RAW, variant]) + payload_tail
            packet = (bytes([len(body)]) + body) if framed else body
            variants.append((variant, host, packet))
    return variants


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", help="send only to this address")
    ap.add_argument("--port", type=int, default=47820, help="game socket port (random, see above); for --sniff: the broadcast port MP_Config.PORT")
    ap.add_argument("--local-port", type=int, default=47821)
    ap.add_argument("--timeout", type=float, default=120)
    ap.add_argument("--sniff", action="store_true")
    args = ap.parse_args()

    if args.sniff:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            s.bind(("0.0.0.0", args.port))
        except OSError as e:
            print(f"Could not share UDP port {args.port}: {e}")
            return 1
        s.settimeout(1.0)
        print(f"Sniffing UDP {args.port} for {args.timeout:.0f} s. Press Ctrl+Shift+P in the game.")
        end = time.time() + args.timeout
        while time.time() < end:
            try:
                data, addr = s.recvfrom(65535)
            except (socket.timeout, ConnectionResetError):
                continue
            report(data, addr)
        return 0

    hosts = [args.host] if args.host else ["127.0.0.1"] + ([lan_address()] if lan_address() else [])
    variants = build_variants(hosts)

    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("0.0.0.0", args.local_port))
    s.settimeout(0.5)

    print(f"Sending PROBE_RAW variants to port {args.port} from UDP {args.local_port} every 2 s:")
    for variant, host, packet in variants:
        print(f"  variant {variant:02X}: to {host:15} {packet.hex(' ').upper()}")
    print("The game should log 'Wire probe: PROBE_RAW ...' for each variant that arrives.\n")

    end, next_send, answers, stop_at = time.time() + args.timeout, 0, 0, None
    while time.time() < end and (stop_at is None or time.time() < stop_at):
        if time.time() >= next_send and stop_at is None:
            for _, host, packet in variants:
                try:
                    s.sendto(packet, (host, args.port))
                except OSError as e:
                    print(f"send to {host} failed: {e}")
            next_send = time.time() + 2
            print(".", end="", flush=True)
        try:
            data, addr = s.recvfrom(65535)
        except (socket.timeout, ConnectionResetError):
            # ConnectionResetError: Windows reports ICMP port unreachable (port not open yet)
            continue
        if report(data, addr) in (PROBE, PROBE_LONG):
            answers += 1
            if stop_at is None:
                stop_at = time.time() + 3      # collect the remaining answers, then stop

    if answers == 0:
        print("\nNo answer. Please paste the 'Wire probe' lines of the game log "
              "(%LOCALAPPDATA%\\SubwaySim2\\Saved\\Logs\\SubwaySim2.log).")
        return 1
    print(f"\n{answers} answer packet(s). Please paste this output and the 'Wire probe' lines of the game log.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
