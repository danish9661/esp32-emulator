#!/bin/sh
# Create the host TAP interface the emulator's tap backend expects.
# Linux only; needs sudo. Usage: tools/setup-tap.sh [tap0] [10.0.2.1/24]
set -eu

TAP=${1:-tap0}
CIDR=${2:-10.0.2.1/24}
NET=${CIDR%/*}
GATEWAY_CIDR=$CIDR

if ! command -v ip >/dev/null 2>&1; then
  echo "setup-tap: iproute2 (ip) not found" >&2; exit 1
fi

# Create + address + up (idempotent where ip allows).
ip tuntap add dev "$TAP" mode tap 2>/dev/null || true
ip addr flush dev "$TAP" 2>/dev/null || true
ip addr add "$GATEWAY_CIDR" dev "$TAP"
ip link set "$TAP" up

# NAT out to the host's default route so guest traffic reaches the LAN/internet.
if ! iptables -t nat -C POSTROUTING -o "$(ip route show default | awk '{print $5; exit}')" -j MASQUERADE 2>/dev/null; then
  sudo iptables -t nat -A POSTROUTING -o "$(ip route show default | awk '{print $5; exit}')" -j MASQUERADE
fi
sysctl -qw net.ipv4.ip_forward=1

echo "TAP $TAP up at $GATEWAY_CIDR; run the emulator with --net tap,ifname=$TAP,net=${NET}.0/24"
echo "teardown: sudo ip tuntap del dev $TAP mode tap"
