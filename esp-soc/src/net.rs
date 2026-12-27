//! A minimal virtual network behind the virtual access point: DHCP, ARP and ICMP echo, enough for
//! firmware to get an IP address and see the link as usable, and the IPv6 next door to it (NDP
//! answers, Router Advertisements for SLAAC, ICMPv6 echo; see `ipv6` below). Frames in and out are
//! Ethernet II. In relay mode none of this answers: the host gateway owns the wire instead.
//!
//! Default layout (QEMU's user-mode numbering, so it looks familiar):
//!   10.0.2.2  gateway / DHCP server  (MAC 02:53:49:4d:00:02)
//!   10.0.2.3  DNS
//!   10.0.2.15 the station
//! Outbound traffic to the real world needs a NAT backend (docs/networking-plan.md); until then this
//! answers everything on the local subnet.

pub(crate) mod packet;
use packet::{checksum, dns_question, dns_reply, ethernet, ip_packet, ipv6_checksum, ipv6_packet, ipv6_str, link_local, solicited_node, transport_checksum, udp_packet, GATEWAY_MAC};

/// `epoch=S` as `--wifi` and `--net` take it: seconds since 1970, at most 32 bits of them
/// (2106-02-07), so the network's clock in microseconds never overflows.
pub fn parse_epoch(v: &str) -> Result<u64, String> {
    v.parse().ok().filter(|&s| s <= u32::MAX as u64).ok_or_else(|| format!("invalid epoch '{v}': expected seconds since 1970, at most {}", u32::MAX))
}

/// `station=A.B.C.D` as `--net` takes it: a unicast IPv4 address outside 0/8, 127/8 and 224/3,
/// whose last byte is neither the network's (0) nor the broadcast's (255) on its /24.
pub fn parse_station(v: &str) -> Result<[u8; 4], String> {
    v.parse::<std::net::Ipv4Addr>().ok().map(|a| a.octets()).filter(|o| !matches!(o[0], 0 | 127 | 224..) && !matches!(o[3], 0 | 255))
        .ok_or_else(|| format!("invalid station address '{v}': expected a unicast IPv4 address whose last byte is 1 to 254"))
}

pub struct VirtualNet {
    pub gw_mac: [u8; 6],
    pub gw_ip: [u8; 4],
    pub dns_ip: [u8; 4],
    pub sta_ip: [u8; 4],
    pub mask: [u8; 4],
    pub log: bool,
    /// user-mode NAT to the host's network; None keeps everything inside the emulated subnet
    pub nat: Option<crate::nat::Nat>,
    /// answer SNTP here even with a NAT (the host's clock), instead of relaying it
    pub local_ntp: bool,
    pub dhcp_acks: u64,
    pub dns_answers: u64,
    pub ntp_answers: u64,
    pub tcp_rejects: u64,
    pub arp_replies: u64,
    pub pings: u64,
    /// IPv6 answers on this network: Router Advertisements (RS), Neighbor Advertisements (NS for a
    /// gateway IPv6 address), ICMPv6 echo replies, and UDP echoes to port 5683 on a gateway IPv6
    /// address, the services the unified gateway crafts for ESP32 boards (its `ipv6.go`, on the
    /// `fd00::/64` prefix below)
    pub ra_answers: u64,
    pub na_answers: u64,
    pub pings6: u64,
    pub udp6_echoes: u64,
    pub unhandled: u64,
    /// Station MAC from frames the guest sent, so inbound NAT SYNs can be addressed.
    pub sta_mac: [u8; 6],
    now_us: u64,
    /// the network's clock at power-on, microseconds since 1970: SNTP answers it plus emulated
    /// time, so a run that asks for the time is the same every time. Without one, the host's
    /// clock at the first answer fixes it (read then, not at attach: the browser build gets the
    /// host's time from its page only once a run is going).
    pub epoch_us: Option<u64>,
}

/// The gateway's ULA address and the prefix its Router Advertisements offer: the unified gateway's
/// ESP32 realm (`openhw-unified-gateway/ipv6.go`: `fd00::1` on `fd00::/64`, finite lifetimes the
/// guest's lwIP stack handles). The gateway's link-local there is its own MAC's EUI-64; here it is
/// this network's `gw_mac`'s, so the built-in network and the gateway are never both asked (relay
/// mode bypasses this network entirely). The Pico realm there (`fd00:4::/64`, NAT64) is the
/// gateway relay's business, not this network's.
const GW_ULA6: [u8; 16] = [0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const PREFIX6: [u8; 16] = [0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const ALL_NODES6: [u8; 16] = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];

fn be16(b: &[u8]) -> u16 { u16::from_be_bytes([b[0], b[1]]) }
fn ntp_fraction(nanos: u32) -> u32 {
    (((nanos as u64) << 32) / 1_000_000_000) as u32
}

impl VirtualNet {
    pub fn new(log: bool) -> Self {
        VirtualNet { gw_mac: GATEWAY_MAC, gw_ip: [10, 0, 2, 2], dns_ip: [10, 0, 2, 3],
                     sta_ip: [10, 0, 2, 15], mask: [255, 255, 255, 0],
                     log, nat: None, local_ntp: false, dhcp_acks: 0, dns_answers: 0, ntp_answers: 0, tcp_rejects: 0, arp_replies: 0, pings: 0,
                     ra_answers: 0, na_answers: 0, pings6: 0, udp6_echoes: 0, unhandled: 0, sta_mac: [0; 6], now_us: 0, epoch_us: None }
    }

    /// Lease the station `ip` (`--net nat,station=`, `parse_station`): the gateway and DNS server
    /// keep the default layout's host numbers on its /24 (.2 and .3, or .1 and .4 if the station
    /// takes one of those).
    pub fn set_station_ip(&mut self, ip: [u8; 4]) {
        let host = |n: u8| [ip[0], ip[1], ip[2], n];
        (self.sta_ip, self.gw_ip, self.dns_ip) = (ip, host(if ip[3] == 2 { 1 } else { 2 }), host(if ip[3] == 3 { 4 } else { 3 }));
    }

    /// Put `nat` behind the network, with its forwarded flows coming from this gateway.
    pub fn set_nat(&mut self, mut nat: Option<crate::nat::Nat>) {
        if let Some(n) = nat.as_mut() { n.set_gateway(self.gw_ip); }
        self.nat = nat;
    }

    /// Handle one Ethernet frame from the station; returns frames to send back to it.
    pub fn handle(&mut self, eth: &[u8], now_us: u64) -> Vec<Vec<u8>> {
        if eth.len() < 14 { return Vec::new(); }
        self.now_us = now_us;
        let mut src = [0u8; 6]; src.copy_from_slice(&eth[6..12]);
        self.sta_mac = src;
        match be16(&eth[12..14]) {
            0x0806 => self.arp(&eth[14..], &src),
            0x0800 => self.ipv4(&eth[14..], &src),
            0x86dd => self.ipv6(&eth[14..], &src),
            et => { self.unhandled += 1; if self.log { eprintln!("[net] ignoring ethertype {:#06x} ({} bytes)", et, eth.len()); } Vec::new() }
        }
    }

    fn frame(&self, dst: &[u8; 6], ethertype: u16, payload: &[u8]) -> Vec<u8> {
        ethernet(dst, &self.gw_mac, ethertype, payload)
    }

    fn arp(&mut self, p: &[u8], src: &[u8; 6]) -> Vec<Vec<u8>> {
        if p.len() < 28 || be16(&p[6..8]) != 1 { return Vec::new(); }          // only requests
        let target = &p[24..28];
        if target == self.sta_ip { return Vec::new(); }                          // not ours to answer
        let mut r = Vec::with_capacity(28);
        r.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);                          // ethernet/ipv4, reply
        r.extend_from_slice(&self.gw_mac); r.extend_from_slice(target);           // sender = the address asked for
        r.extend_from_slice(src); r.extend_from_slice(&p[14..18]);                // target = the station
        self.arp_replies += 1;
        if self.log { eprintln!("[net] ARP who-has {}.{}.{}.{} -> {}", target[0], target[1], target[2], target[3], crate::wifi::mac_str(&self.gw_mac)); }
        vec![self.frame(src, 0x0806, &r)]
    }

    fn invalid_ipv4(&mut self) -> Vec<Vec<u8>> {
        self.unhandled += 1;
        if self.log { eprintln!("[net] ignoring malformed or fragmented IPv4 packet"); }
        Vec::new()
    }

    fn ipv4(&mut self, p: &[u8], src: &[u8; 6]) -> Vec<Vec<u8>> {
        if p.len() < 20 { return self.invalid_ipv4(); }
        let ihl = ((p[0] & 0xf) as usize) * 4;
        if p[0] >> 4 != 4 || ihl < 20 || p.len() < ihl { return self.invalid_ipv4(); }
        // Trust the header's total length: the frame may carry padding or a trailing FCS.
        let total = u16::from_be_bytes([p[2], p[3]]) as usize;
        if total < ihl || total > p.len() || be16(&p[6..8]) & 0x3fff != 0 { return self.invalid_ipv4(); }
        let (proto, mut body) = (p[9], &p[ihl..total]);
        if proto == 17 {
            if body.len() < 8 { return self.invalid_ipv4(); }
            let len = be16(&body[4..6]) as usize;
            if len < 8 || len > body.len() { return self.invalid_ipv4(); }
            body = &body[..len];
        }
        let mut sip = [0u8; 4]; sip.copy_from_slice(&p[12..16]);
        let mut dip = [0u8; 4]; dip.copy_from_slice(&p[16..20]);
        match proto {
            17 if body.len() >= 8 && be16(&body[2..4]) == 67 => self.dhcp(&body[8..], src),
            17 if body.len() >= 8 && self.local_ntp && be16(&body[2..4]) == 123 => self.ntp(&body[8..], src, &sip, &dip, be16(&body[0..2])),
            // with NAT the flow goes out through a host socket; DNS is redirected to the host's own
            // resolver but still looks like it came from the emulated one
            17 if body.len() >= 8 && self.nat.is_some() => {
                let (sport, dport) = (be16(&body[0..2]), be16(&body[2..4]));
                let now = self.now_us;
                // a transport that resolves names itself answers DNS
                if dport == 53 && self.nat.as_mut().unwrap().dns_query(src, &sip, sport, &dip, &body[8..], now) { return Vec::new(); }
                let (host_dst, reply_src) = if dport == 53 { (self.nat.as_ref().unwrap().resolver, dip) } else { (dip, dip) };
                self.nat.as_mut().unwrap().udp_out(src, &sip, sport, &host_dst, &reply_src, dport, &body[8..], now);
                Vec::new()
            }
            6 if self.nat.is_some() => {
                let now = self.now_us;
                self.nat.as_mut().unwrap().tcp_in(src, &sip, &dip, body, now)
            }
            17 if body.len() >= 8 && be16(&body[2..4]) == 53 => self.dns(&body[8..], src, &sip, &dip, be16(&body[0..2])),
            17 if body.len() >= 8 && be16(&body[2..4]) == 123 => self.ntp(&body[8..], src, &sip, &dip, be16(&body[0..2])),
            6 if body.len() >= 20 && body[13] & 0x02 != 0 && body[13] & 0x10 == 0 => self.tcp_reject(body, src, &sip, &dip),
            1 if body.len() >= 8 && body[0] == 8 => {                              // ICMP echo request
                let mut icmp = body.to_vec(); icmp[0] = 0; icmp[2] = 0; icmp[3] = 0;
                let c = checksum(&icmp, 0).to_be_bytes(); icmp[2] = c[0]; icmp[3] = c[1];
                self.pings += 1;
                let mut dst_ip = [0u8; 4]; dst_ip.copy_from_slice(&p[12..16]);
                let mut src_ip = [0u8; 4]; src_ip.copy_from_slice(&p[16..20]);
                if self.log { eprintln!("[net] ICMP echo request -> reply ({} bytes)", icmp.len()); }
                vec![self.frame(src, 0x0800, &ip_packet(1, &src_ip, &dst_ip, &icmp))]
            }
            _ => { self.unhandled += 1; if self.log { eprintln!("[net] ignoring IPv4 proto {} ({} bytes)", proto, p.len()); } Vec::new() }
        }
    }

    /// BOOTP/DHCP: answer DISCOVER with OFFER and REQUEST with ACK.
    fn dhcp(&mut self, d: &[u8], src: &[u8; 6]) -> Vec<Vec<u8>> {
        if d.len() < 240 || d[0] != 1 || d[236..240] != [0x63, 0x82, 0x53, 0x63] { return Vec::new(); }
        let mut msg_type = 0u8;
        let mut i = 240;
        while i + 1 < d.len() {
            let (opt, len) = (d[i], d[i + 1] as usize);
            if opt == 255 { break; }
            if opt == 0 { i += 1; continue; }
            if i + 2 + len > d.len() { break; }
            if opt == 53 && len == 1 { msg_type = d[i + 2]; }
            i += 2 + len;
        }
        let reply_type = match msg_type { 1 => 2, 3 => 5, _ => return Vec::new() };   // DISCOVER->OFFER, REQUEST->ACK

        let mut b = vec![0u8; 240];
        b[0] = 2; b[1] = 1; b[2] = 6;                                   // BOOTREPLY, ethernet, 6-byte MAC
        b[4..8].copy_from_slice(&d[4..8]);                              // xid
        b[10..12].copy_from_slice(&d[10..12]);                          // flags
        b[16..20].copy_from_slice(&self.sta_ip);                        // yiaddr
        b[20..24].copy_from_slice(&self.gw_ip);                         // siaddr
        b[28..34].copy_from_slice(src);                                 // chaddr
        b[236..240].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
        b.extend_from_slice(&[53, 1, reply_type]);
        b.extend_from_slice(&[54, 4]); b.extend_from_slice(&self.gw_ip);         // server id
        b.extend_from_slice(&[51, 4, 0, 1, 0x51, 0x80]);                          // lease 86400 s
        b.extend_from_slice(&[1, 4]); b.extend_from_slice(&self.mask);
        b.extend_from_slice(&[3, 4]); b.extend_from_slice(&self.gw_ip);           // router
        b.extend_from_slice(&[6, 4]); b.extend_from_slice(&self.dns_ip);          // DNS
        b.push(255);
        while b.len() < 300 { b.push(0); }

        let mut udp = Vec::with_capacity(8 + b.len());
        udp.extend_from_slice(&67u16.to_be_bytes()); udp.extend_from_slice(&68u16.to_be_bytes());
        udp.extend_from_slice(&((8 + b.len()) as u16).to_be_bytes()); udp.extend_from_slice(&[0, 0]);   // checksum optional in IPv4
        udp.extend_from_slice(&b);

        if reply_type == 5 { self.dhcp_acks += 1; }
        if self.log { eprintln!("[net] DHCP {} -> {} for {}.{}.{}.{}", if msg_type == 1 { "DISCOVER" } else { "REQUEST" },
                                if reply_type == 2 { "OFFER" } else { "ACK" },
                                self.sta_ip[0], self.sta_ip[1], self.sta_ip[2], self.sta_ip[3]); }
        // Unicast the reply unless the client asked for a broadcast one (BOOTP flags bit 15): a
        // unicast frame travels under the pairwise key, which keeps the group key out of the picture.
        let want_bcast = d[10] & 0x80 != 0;
        let (l2, l3) = if want_bcast { ([0xffu8; 6], [255u8, 255, 255, 255]) } else { (*src, self.sta_ip) };
        let ip = ip_packet(17, &self.gw_ip, &l3, &udp);
        vec![self.frame(&l2, 0x0800, &ip)]
    }
}

impl VirtualNet {
    /// Pump the NAT's host sockets; returns frames for the guest.
    pub fn poll(&mut self, now_us: u64) -> Vec<Vec<u8>> {
        self.now_us = now_us;
        match &mut self.nat {
            Some(n) => { n.set_station(self.sta_mac); n.poll(now_us) }
            None => Vec::new(),
        }
    }

    /// Answer A queries with the local resolver address, so name lookups resolve to something that
    /// exists in the emulated network (NTP in particular). AAAA is answered empty so IPv6 is skipped.
    fn dns(&mut self, q: &[u8], src: &[u8; 6], sip: &[u8; 4], dip: &[u8; 4], sport: u16) -> Vec<Vec<u8>> {
        let Some(question) = dns_question(q) else { return Vec::new() };
        let qtype = question.qtype;
        let r = dns_reply(&q[..question.end], qtype, &[self.dns_ip], 60, 0);
        self.dns_answers += 1;
        if self.log { eprintln!("[net] DNS {} {} -> {}", question.name, if qtype == 1 { "A" } else { "AAAA" },
                                if qtype == 1 { format!("{}.{}.{}.{}", self.dns_ip[0], self.dns_ip[1], self.dns_ip[2], self.dns_ip[3]) } else { "(none)".into() }); }
        let udp = udp_packet(dip, sip, 53, sport, &r);
        vec![self.frame(src, 0x0800, &ip_packet(17, dip, sip, &udp))]
    }

    /// SNTP: the network's clock, so firmware waiting for time gets it.
    #[allow(clippy::identity_op, reason = "the zero leap-indicator field remains visible in the packed header")]
    fn ntp(&mut self, q: &[u8], src: &[u8; 6], sip: &[u8; 4], dip: &[u8; 4], sport: u16) -> Vec<Vec<u8>> {
        if q.len() < 48 { return Vec::new(); }
        let now_us = self.now_us;
        let epoch = *self.epoch_us.get_or_insert_with(|| (crate::host::unix_time_ms() * 1000).saturating_sub(now_us));
        let now = std::time::Duration::from_micros(epoch.saturating_add(now_us));
        let secs = (now.as_secs() + 2_208_988_800) as u32;               // seconds since 1900
        let frac = ntp_fraction(now.subsec_nanos());
        let mut r = vec![0u8; 48];
        r[0] = (0 << 6) | (4 << 3) | 4;                                  // no warning, version 4, server
        r[1] = 1;                                                        // stratum 1
        r[2] = q[2]; r[3] = 0xec;                                        // poll, precision
        r[12..16].copy_from_slice(b"LOCL");
        for off in [16usize, 32, 40] {                                   // reference, receive, transmit
            r[off..off + 4].copy_from_slice(&secs.to_be_bytes());
            r[off + 4..off + 8].copy_from_slice(&frac.to_be_bytes());
        }
        r[24..32].copy_from_slice(&q[40..48]);                           // originate = client transmit
        self.ntp_answers += 1;
        if self.log { eprintln!("[net] NTP request -> {} s since 1900", secs); }
        let udp = udp_packet(dip, sip, 123, sport, &r);
        vec![self.frame(src, 0x0800, &ip_packet(17, dip, sip, &udp))]
    }

    /// Nothing here speaks TCP yet, so refuse connections immediately instead of letting firmware
    /// sit in a 30-second connect timeout. A NAT backend is what will make these work.
    fn tcp_reject(&mut self, t: &[u8], src: &[u8; 6], sip: &[u8; 4], dip: &[u8; 4]) -> Vec<Vec<u8>> {
        let (sport, dport) = (be16(&t[0..2]), be16(&t[2..4]));
        let seq = u32::from_be_bytes([t[4], t[5], t[6], t[7]]);
        let mut r = Vec::with_capacity(20);
        r.extend_from_slice(&dport.to_be_bytes()); r.extend_from_slice(&sport.to_be_bytes());
        r.extend_from_slice(&[0, 0, 0, 0]);                              // seq 0
        r.extend_from_slice(&seq.wrapping_add(1).to_be_bytes());          // ack the SYN
        r.extend_from_slice(&[0x50, 0x14, 0, 0, 0, 0, 0, 0]);            // RST|ACK
        let c = transport_checksum(dip, sip, 6, &r).to_be_bytes(); r[16] = c[0]; r[17] = c[1];
        self.tcp_rejects += 1;
        if self.log { eprintln!("[net] TCP {}.{}.{}.{}:{} -> refused (no NAT backend yet)", dip[0], dip[1], dip[2], dip[3], dport); }
        vec![self.frame(src, 0x0800, &ip_packet(6, dip, sip, &r))]
    }

    fn invalid_ipv6(&mut self) -> Vec<Vec<u8>> {
        self.unhandled += 1;
        if self.log { eprintln!("[net] ignoring malformed IPv6 packet"); }
        Vec::new()
    }

    /// One of this gateway's own IPv6 addresses: its link-local (from `gw_mac`) or its ULA.
    fn gw6_ours(&self, a: &[u8; 16]) -> bool { *a == link_local(&self.gw_mac) || *a == GW_ULA6 }

    /// IPv6 next door to the IPv4 above, for the same guest: Router Solicitations answered with a
    /// unicast Router Advertisement carrying the `fd00::/64` SLAAC prefix (multicast only when the
    /// solicitation came from `::`, which a guest without a link-local yet sends), Neighbor
    /// Solicitations for a gateway address answered with a Neighbor Advertisement, echo requests to
    /// a gateway address answered, and the gateway's UDP echo service (port 5683, as the unified
    /// gateway crafts it). Everything else — egress to the real IPv6 internet, NAT64 included, and
    /// DHCPv6 — is not served here: the NAT transport is IPv4 sockets only, and in relay mode the
    /// gateway owns those frames instead (this network is bypassed there, so the two never both
    /// answer). No extension headers: a non-58/17/6 next header is ignored, as the gateway's
    /// snooper does.
    fn ipv6(&mut self, p: &[u8], src: &[u8; 6]) -> Vec<Vec<u8>> {
        if p.len() < 40 || p[0] >> 4 != 6 { return self.invalid_ipv6(); }
        // Trust the header's payload length: the frame may carry padding or a trailing FCS.
        let total = 40 + be16(&p[4..6]) as usize;
        if total > p.len() { return self.invalid_ipv6(); }
        let (next, mut body) = (p[6], &p[40..total]);
        let (sip, dip): ([u8; 16], [u8; 16]) = (p[8..24].try_into().unwrap(), p[24..40].try_into().unwrap());
        match next {
            58 => self.icmpv6(body, &sip, &dip, src),
            17 => {
                if body.len() < 8 { return self.invalid_ipv6(); }
                let len = be16(&body[4..6]) as usize;
                if len < 8 || len > body.len() { return self.invalid_ipv6(); }
                body = &body[..len];
                self.udp6(body, &sip, &dip, src)
            }
            6 => self.tcp6(body, &sip, &dip, src),
            _ => { self.unhandled += 1; if self.log { eprintln!("[net] ignoring IPv6 next header {} ({} bytes)", next, p.len()); } Vec::new() }
        }
    }

    fn icmpv6(&mut self, body: &[u8], sip: &[u8; 16], dip: &[u8; 16], src: &[u8; 6]) -> Vec<Vec<u8>> {
        if body.len() < 8 { return self.invalid_ipv6(); }
        match body[0] {
            133 => self.ra(sip, src),                                   // Router Solicitation
            135 => {                                                     // Neighbor Solicitation
                if body.len() < 24 { return self.invalid_ipv6(); }
                let target: [u8; 16] = body[8..24].try_into().unwrap();
                if !self.gw6_ours(&target) { return Vec::new(); }        // not ours to answer
                self.na(sip, src, &target)
            }
            128 if self.gw6_ours(dip) => {                               // Echo Request to us
                let mut icmp = body.to_vec(); icmp[0] = 129; icmp[1] = 0; icmp[2] = 0; icmp[3] = 0;
                let c = ipv6_checksum(dip, sip, 58, &icmp).to_be_bytes(); icmp[2] = c[0]; icmp[3] = c[1];
                self.pings6 += 1;
                if self.log { eprintln!("[net] ICMPv6 echo request -> reply ({})", ipv6_str(dip)); }
                vec![self.frame(src, 0x86dd, &ipv6_packet(58, 255, dip, sip, &icmp))]
            }
            _ => Vec::new()
        }
    }

    /// A Router Advertisement like the gateway's ESP32 one: hop limit 64, the solicited prefix with
    /// finite lifetimes (not infinite; lwIP mishandles those), MTU 1500, no M/O flags (SLAAC only,
    /// no DHCPv6) and no RDNSS (the guest's DNS still comes from DHCP, as on IPv4).
    fn ra(&mut self, sip: &[u8; 16], src: &[u8; 6]) -> Vec<Vec<u8>> {
        let gw_ll = link_local(&self.gw_mac);
        let (dst_ip, dst_mac) = if *sip == [0; 16] { (ALL_NODES6, [0x33, 0x33, 0, 0, 0, 1]) } else { (*sip, *src) };
        let mut m = vec![0u8; 64];
        m[0] = 134; m[4] = 64; m[6..8].copy_from_slice(&1800u16.to_be_bytes());   // router lifetime 1800 s
        m[16] = 1; m[17] = 1; m[18..24].copy_from_slice(&self.gw_mac);             // source link-layer
        m[24] = 5; m[25] = 1; m[28..32].copy_from_slice(&1500u32.to_be_bytes());   // MTU
        m[32] = 3; m[33] = 4; m[34] = 64; m[35] = 0xc0;                            // prefix info: /64, L+A
        m[36..40].copy_from_slice(&86400u32.to_be_bytes());
        m[40..44].copy_from_slice(&14400u32.to_be_bytes());
        m[48..64].copy_from_slice(&PREFIX6);
        let c = ipv6_checksum(&gw_ll, &dst_ip, 58, &m).to_be_bytes(); m[2] = c[0]; m[3] = c[1];
        self.ra_answers += 1;
        if self.log { eprintln!("[net] IPv6 RS -> RA ({})", ipv6_str(&dst_ip)); }
        vec![self.frame(&dst_mac, 0x86dd, &ipv6_packet(58, 255, &gw_ll, &dst_ip, &m))]
    }

    /// A Neighbor Advertisement for `target`: solicited and override, as a router's is.
    fn na(&mut self, sip: &[u8; 16], src: &[u8; 6], target: &[u8; 16]) -> Vec<Vec<u8>> {
        let (dst_ip, dst_mac) = if *sip == [0; 16] { solicited_node(target) } else { (*sip, *src) };
        let mut m = vec![0u8; 32];
        m[0] = 136; m[4] = 0x60;                                                   // solicited + override
        m[8..24].copy_from_slice(target);
        m[24] = 2; m[25] = 1; m[26..32].copy_from_slice(&self.gw_mac);             // target link-layer
        let c = ipv6_checksum(target, &dst_ip, 58, &m).to_be_bytes(); m[2] = c[0]; m[3] = c[1];
        self.na_answers += 1;
        if self.log { eprintln!("[net] IPv6 NS({}) -> NA", ipv6_str(target)); }
        vec![self.frame(&dst_mac, 0x86dd, &ipv6_packet(58, 255, target, &dst_ip, &m))]
    }

    /// The gateway's UDP echo service: a datagram to port 5683 on a gateway address comes straight
    /// back with its ports swapped (`ipv6.go` in the unified gateway). Any other UDP — DHCPv6
    /// included — is not served here and counted ignored.
    fn udp6(&mut self, u: &[u8], sip: &[u8; 16], dip: &[u8; 16], src: &[u8; 6]) -> Vec<Vec<u8>> {
        let (sport, dport) = (be16(&u[0..2]), be16(&u[2..4]));
        if !self.gw6_ours(dip) || dport != 5683 {
            self.unhandled += 1;
            if self.log { eprintln!("[net] ignoring IPv6 UDP {}:{} -> {}:{} ({} bytes)", ipv6_str(sip), sport, ipv6_str(dip), dport, u.len()); }
            return Vec::new();
        }
        let mut r = u.to_vec();
        r[0..2].copy_from_slice(&u[2..4]); r[2..4].copy_from_slice(&u[0..2]);
        r[6] = 0; r[7] = 0;
        let c = ipv6_checksum(dip, sip, 17, &r);
        r[6..8].copy_from_slice(&if c == 0 { 0xffff } else { c }.to_be_bytes());
        self.udp6_echoes += 1;
        if self.log { eprintln!("[net] IPv6 UDP echo on {}:{} ({} bytes)", ipv6_str(dip), dport, r.len()); }
        vec![self.frame(src, 0x86dd, &ipv6_packet(17, 64, dip, sip, &r))]
    }

    /// No IPv6 transport behind this network (the NAT's sockets are IPv4), so a SYN is refused at
    /// once, as `tcp_reject` refuses one on IPv4 without a NAT.
    fn tcp6(&mut self, t: &[u8], sip: &[u8; 16], dip: &[u8; 16], src: &[u8; 6]) -> Vec<Vec<u8>> {
        if t.len() < 20 || t[13] & 0x02 == 0 || t[13] & 0x10 != 0 {
            self.unhandled += 1;
            if self.log { eprintln!("[net] ignoring IPv6 TCP ({} bytes)", t.len()); }
            return Vec::new();
        }
        let (sport, dport) = (be16(&t[0..2]), be16(&t[2..4]));
        let seq = u32::from_be_bytes([t[4], t[5], t[6], t[7]]);
        let mut r = Vec::with_capacity(20);
        r.extend_from_slice(&dport.to_be_bytes()); r.extend_from_slice(&sport.to_be_bytes());
        r.extend_from_slice(&[0, 0, 0, 0]);
        r.extend_from_slice(&seq.wrapping_add(1).to_be_bytes());
        r.extend_from_slice(&[0x50, 0x14, 0, 0, 0, 0, 0, 0]);
        let c = ipv6_checksum(dip, sip, 6, &r).to_be_bytes(); r[16] = c[0]; r[17] = c[1];
        self.tcp_rejects += 1;
        if self.log { eprintln!("[net] IPv6 TCP {}:{} -> refused (no IPv6 NAT backend)", dport, ipv6_str(dip)); }
        vec![self.frame(src, 0x86dd, &ipv6_packet(6, 64, dip, sip, &r))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SNTP hands out the network's clock plus emulated time: with a fixed epoch the answer is the
    /// same every run; without one the host's clock is read once, at the first answer.
    #[test]
    fn an_epoch_past_32_bits_of_seconds_is_refused() {
        assert_eq!(parse_epoch("4294967295"), Ok(4_294_967_295));
        for v in ["4294967296", "18446744073709551615", "-1", "soon"] { assert!(parse_epoch(v).is_err(), "{v}"); }
    }

    #[test]
    fn sntp_answers_the_epoch_plus_emulated_time() {
        let transmit = |net: &mut VirtualNet, now_us: u64| {
            net.now_us = now_us;
            let f = net.ntp(&[0x23; 48], &[2; 6], &net.sta_ip.clone(), &net.gw_ip.clone(), 123).remove(0);
            u32::from_be_bytes(f[14 + 20 + 8 + 40..][..4].try_into().unwrap()) as u64
        };
        let mut net = VirtualNet::new(false);
        net.epoch_us = Some(1_700_000_000_000_000);
        assert_eq!(transmit(&mut net, 2_500_000), 1_700_000_002 + 2_208_988_800, "epoch + 2.5 s, whole seconds");
        assert_eq!(transmit(&mut net, 62_500_000), 1_700_000_062 + 2_208_988_800);
        let mut host = VirtualNet::new(false);
        let first = transmit(&mut host, 1_000_000);
        assert!(host.epoch_us.is_some(), "fixed at the first answer");
        assert_eq!(transmit(&mut host, 11_000_000), first + 10, "then emulated time, not the host's");
    }

    #[test]
    fn a_station_address_is_a_unicast_host_on_its_24() {
        assert_eq!(parse_station("192.168.1.50"), Ok([192, 168, 1, 50]));
        assert_eq!(parse_station("10.0.2.15"), Ok([10, 0, 2, 15]));
        for v in ["0.1.2.3", "127.0.0.1", "224.0.0.1", "255.255.255.255", "192.168.1.0", "192.168.1.255", "192.168.1", "::1", ""] {
            assert!(parse_station(v).is_err(), "{v}");
        }
    }

    #[test]
    fn a_station_address_moves_the_lease_with_the_gateway_and_dns_beside_it() {
        let mut net = VirtualNet::new(false);
        net.set_station_ip([192, 168, 1, 50]);
        let mut request = vec![0; 240];
        request[0..3].copy_from_slice(&[1, 1, 6]);
        request[236..240].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
        request.extend_from_slice(&[53, 1, 3, 255]);
        let ack = net.dhcp(&request, &[2, 1, 2, 3, 4, 5]).remove(0);
        let (ip, bootp) = (&ack[14..34], &ack[42..]);
        assert_eq!((&ip[12..16], &ip[16..20]), (&[192, 168, 1, 2][..], &[192, 168, 1, 50][..]));
        assert_eq!((&bootp[16..20], &bootp[240..243]), (&[192, 168, 1, 50][..], &[53, 1, 5][..]));
        assert_eq!((&bootp[245..249], &bootp[263..267], &bootp[269..273]), (&[192, 168, 1, 2][..], &[192, 168, 1, 2][..], &[192, 168, 1, 3][..]));
        let moved = |ip: [u8; 4]| { let mut net = VirtualNet::new(false); net.set_station_ip(ip); (net.gw_ip, net.dns_ip) };
        assert_eq!(moved([10, 1, 1, 2]), ([10, 1, 1, 1], [10, 1, 1, 3]));
        assert_eq!(moved([10, 1, 1, 3]), ([10, 1, 1, 2], [10, 1, 1, 4]));
        let default = VirtualNet::new(false);
        assert_eq!(moved([10, 0, 2, 15]), (default.gw_ip, default.dns_ip));
    }

    #[test]
    fn ntp_fraction_converts_nanoseconds() {
        assert_eq!(ntp_fraction(500_000_000), 0x8000_0000);
        assert_eq!(ntp_fraction(250_000_000), 0x4000_0000);
    }

    #[test]
    fn malformed_ip_udp_and_icmp_are_rejected_before_dispatch() {
        let mut net = VirtualNet::new(false);
        net.nat = Some(crate::nat::Nat::new(false));
        for proto in [1, 17] {
            for len in 0..8 {
                let mut body = vec![0; len];
                if proto == 1 && len > 0 { body[0] = 8; }
                let packet = ip_packet(proto, &net.sta_ip, &net.gw_ip, &body);
                assert!(net.ipv4(&packet, &[2; 6]).is_empty());
            }
        }
        let mut packet = ip_packet(1, &net.sta_ip, &net.gw_ip, &[8; 8]);
        for ihl in 0..5 {
            packet[0] = 0x40 | ihl;
            assert!(net.ipv4(&packet, &[2; 6]).is_empty());
        }
        packet[0] = 0x45;
        packet[6] = 0x20; // fragments are not reassembled by this relay
        assert!(net.ipv4(&packet, &[2; 6]).is_empty());
        assert_eq!(net.pings, 0);
        assert_eq!(net.unhandled, 22);
    }

    #[test]
    fn ipv4_options_df_and_frame_padding_preserve_icmp_payload() {
        let mut net = VirtualNet::new(false);
        let request = [8, 0, 0, 0, 0x12, 0x34, 0, 1, 0x42];
        let mut packet = ip_packet(1, &net.sta_ip, &net.gw_ip, &request);
        packet.splice(20..20, [1, 1, 0, 0]); // Four bytes of IPv4 options.
        packet[0] = 0x46;
        packet[6] = 0x40; // DF does not require fragment reassembly.
        let total = packet.len() as u16;
        packet[2..4].copy_from_slice(&total.to_be_bytes());
        packet.extend_from_slice(&[0; 12]); // Link-layer trailer is outside total_len.
        let reply = net.ipv4(&packet, &[2; 6]);
        assert_eq!(reply.len(), 1);
        assert_eq!(&reply[0][38..], &request[4..]);
        assert_eq!(net.unhandled, 0);
    }

    #[test]
    fn udp_length_excludes_extra_ip_body_bytes() {
        let mut net = VirtualNet::new(false);
        let mut request = [0; 48]; request[0] = 0x23;
        let mut udp = udp_packet(&net.sta_ip, &net.gw_ip, 1234, 123, &request);
        udp.extend_from_slice(b"padding");
        let packet = ip_packet(17, &net.sta_ip, &net.gw_ip, &udp);
        let reply = net.ipv4(&packet, &[2; 6]);
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[0].len(), 14 + 20 + 8 + 48);
        assert_eq!(net.ntp_answers, 1);
        assert_eq!(net.unhandled, 0);
    }

    #[test]
    fn icmp_reply_uses_shared_valid_packet_checksums() {
        let mut net = VirtualNet::new(false);
        let mut request = vec![8, 0, 0, 0, 0x12, 0x34, 0, 1, 0x42];
        let check = checksum(&request, 0);
        request[2..4].copy_from_slice(&check.to_be_bytes());
        let packet = ip_packet(1, &net.sta_ip, &net.gw_ip, &request);
        let reply = net.ipv4(&packet, &[2; 6]);
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[0][34], 0);
        assert_eq!(checksum(&reply[0][14..34], 0), 0);
        assert_eq!(checksum(&reply[0][34..], 0), 0);
    }

    const STA6_MAC: [u8; 6] = [2, 0, 0, 0, 0, 3];

    fn ip6_frame(next: u8, sip: &[u8; 16], dip: &[u8; 16], body: &[u8]) -> Vec<u8> {
        ethernet(&[0x33, 0x33, 0, 0, 0, 1], &STA6_MAC, 0x86dd, &ipv6_packet(next, 255, sip, dip, body))
    }

    fn valid6(frame: &[u8], next: u8) -> bool {
        let (sip, dip): ([u8; 16], [u8; 16]) = (frame[22..38].try_into().unwrap(), frame[38..54].try_into().unwrap());
        ipv6_checksum(&sip, &dip, next, &frame[54..]) == 0
    }

    #[test]
    fn link_local_is_the_eui64_of_the_mac() {
        assert_eq!(link_local(&[2, 0, 0, 0, 0, 3]), [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xfe, 0, 0, 3]);
        assert_eq!(ipv6_str(&link_local(&GATEWAY_MAC)), "fe80::53:49ff:fe4d:2");
    }

    #[test]
    fn a_router_solicitation_gets_a_unicast_ra_with_the_slaac_prefix() {
        let mut net = VirtualNet::new(false);
        let sta_ll = link_local(&STA6_MAC);
        let rs = ip6_frame(58, &sta_ll, &ALL_NODES6, &[133, 0, 0, 0, 0, 0, 0, 0]);
        let reply = net.handle(&rs, 1000);
        assert_eq!(reply.len(), 1);
        let f = &reply[0];
        assert_eq!(&f[0..6], &STA6_MAC, "unicast back to the solicitor (a multicast RA never surfaces past the guest's filter)");
        assert_eq!(&f[6..12], &net.gw_mac);
        assert_eq!(f[12..14], [0x86, 0xdd]);
        assert_eq!(&f[22..38], &link_local(&net.gw_mac), "RA source is the gateway link-local");
        assert_eq!(&f[38..54], &sta_ll);
        assert_eq!(f[54], 134);
        assert_eq!(f[54 + 4], 64, "current hop limit");
        assert_eq!(f[54 + 6..54 + 8], 1800u16.to_be_bytes(), "router lifetime");
        assert_eq!((f[54 + 16], f[54 + 17]), (1, 1), "source link-layer option");
        assert_eq!(&f[54 + 18..54 + 24], &net.gw_mac);
        assert_eq!(f[54 + 24], 5, "MTU option");
        assert_eq!(f[54 + 32..54 + 36], [3, 4, 64, 0xc0], "prefix info: /64, L+A");
        assert_eq!(f[54 + 36..54 + 40], 86400u32.to_be_bytes(), "finite valid lifetime, as the gateway's");
        assert_eq!(f[54 + 40..54 + 44], 14400u32.to_be_bytes(), "preferred lifetime");
        assert_eq!(&f[54 + 48..54 + 56], &PREFIX6[..8], "fd00::/64");
        assert!(valid6(f, 58), "RA checksum covers the pseudo-header");
        assert_eq!((net.ra_answers, net.unhandled), (1, 0));
    }

    #[test]
    fn a_router_solicitation_from_the_unspecified_address_gets_a_multicast_ra() {
        let mut net = VirtualNet::new(false);
        let rs = ip6_frame(58, &[0; 16], &ALL_NODES6, &[133, 0, 0, 0, 0, 0, 0, 0]);
        let f = net.handle(&rs, 1000).remove(0);
        assert_eq!(&f[0..6], &[0x33, 0x33, 0, 0, 0, 1]);
        assert_eq!(&f[38..54], &ALL_NODES6);
        assert_eq!(f[54], 134);
        assert!(valid6(&f, 58));
    }

    #[test]
    fn a_neighbor_solicitation_for_a_gateway_address_gets_an_na() {
        let mut net = VirtualNet::new(false);
        let sta_ll = link_local(&STA6_MAC);
        let mut ns = vec![0u8; 24];
        ns[0] = 135; ns[8..24].copy_from_slice(&GW_ULA6);
        let f = net.handle(&ip6_frame(58, &sta_ll, &solicited_node(&GW_ULA6).0, &ns), 1000).remove(0);
        assert_eq!(&f[0..6], &STA6_MAC);
        assert_eq!(&f[22..38], &GW_ULA6, "NA source is the address asked for");
        assert_eq!((f[54], f[54 + 4]), (136, 0x60), "solicited + override");
        assert_eq!(&f[54 + 8..54 + 24], &GW_ULA6);
        assert_eq!(&f[54 + 26..54 + 32], &net.gw_mac, "target link-layer option");
        assert!(valid6(&f, 58));
        assert_eq!(net.na_answers, 1);
        // Not ours, and a DAD probe from `::` for our address: the first is left alone, the
        // second answered to the solicited-node multicast of the target.
        let mut other = vec![0u8; 24];
        other[0] = 135; other[8..24].copy_from_slice(&sta_ll);
        assert!(net.handle(&ip6_frame(58, &sta_ll, &solicited_node(&sta_ll).0, &other), 1000).is_empty());
        let mut dad = vec![0u8; 24];
        dad[0] = 135; dad[8..24].copy_from_slice(&link_local(&net.gw_mac));
        let f = net.handle(&ip6_frame(58, &[0; 16], &solicited_node(&link_local(&net.gw_mac)).0, &dad), 1000).remove(0);
        assert_eq!(&f[0..6], &[0x33, 0x33, 0xff, 0x4d, 0x00, 0x02]);
        assert_eq!(&f[38..54], &solicited_node(&link_local(&net.gw_mac)).0);
        assert_eq!((net.na_answers, net.unhandled), (2, 0));
    }

    #[test]
    fn an_icmpv6_echo_to_a_gateway_address_is_answered() {
        let mut net = VirtualNet::new(false);
        let sta_ll = link_local(&STA6_MAC);
        let mut echo = vec![128, 0, 0, 0, 0x12, 0x34, 0, 7];
        echo.extend_from_slice(b"payload");
        let f = net.handle(&ip6_frame(58, &sta_ll, &GW_ULA6, &echo), 1000).remove(0);
        assert_eq!(&f[22..38], &GW_ULA6);
        assert_eq!(&f[38..54], &sta_ll);
        assert_eq!(f[54], 129);
        assert_eq!(&f[54 + 4..], &echo[4..], "identifier, sequence and data ride back");
        assert!(valid6(&f, 58));
        assert_eq!(net.pings6, 1);
        assert!(net.handle(&ip6_frame(58, &sta_ll, &link_local(&[9; 6]), &echo), 1000).is_empty(), "not a gateway address");
        assert_eq!(net.pings6, 1);
    }

    #[test]
    fn the_udp_echo_service_answers_and_dhcpv6_is_not_served() {
        let mut net = VirtualNet::new(false);
        let sta_ll = link_local(&STA6_MAC);
        let mut udp = vec![0u8; 8];
        udp[0..2].copy_from_slice(&40000u16.to_be_bytes());
        udp[2..4].copy_from_slice(&5683u16.to_be_bytes());
        udp[4..6].copy_from_slice(&12u16.to_be_bytes());
        udp.extend_from_slice(b"ping");
        let f = net.handle(&ip6_frame(17, &sta_ll, &GW_ULA6, &udp), 1000).remove(0);
        assert_eq!(&f[54..56], 5683u16.to_be_bytes(), "ports swapped");
        assert_eq!(&f[56..58], 40000u16.to_be_bytes());
        assert_eq!(&f[62..], b"ping");
        assert!(valid6(&f, 17), "the mandatory IPv6 UDP checksum is filled in");
        assert_eq!(net.udp6_echoes, 1);
        // DHCPv6 (client 546 -> server 547 at ff02::1:2): this network serves none, and neither
        // does the gateway — SLAAC plus IPv4 DHCP carry the guest's configuration.
        let mut dhcp6 = udp.clone();
        dhcp6[0..2].copy_from_slice(&546u16.to_be_bytes());
        dhcp6[2..4].copy_from_slice(&547u16.to_be_bytes());
        assert!(net.handle(&ip6_frame(17, &sta_ll, &ALL_NODES6, &dhcp6), 1000).is_empty());
        assert_eq!(net.unhandled, 1);
    }

    #[test]
    fn an_ipv6_syn_is_refused_at_once() {
        let mut net = VirtualNet::new(false);
        let sta_ll = link_local(&STA6_MAC);
        let nat64: [u8; 16] = [0x00, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0, 192, 0, 2, 1];
        let mut seg = vec![0u8; 20];
        seg[0..2].copy_from_slice(&40000u16.to_be_bytes());
        seg[2..4].copy_from_slice(&80u16.to_be_bytes());
        seg[4..8].copy_from_slice(&12345u32.to_be_bytes());
        seg[12] = 0x50; seg[13] = 0x02;                                        // SYN
        let f = net.handle(&ip6_frame(6, &sta_ll, &nat64, &seg), 1000).remove(0);
        assert_eq!(&f[22..38], &nat64);
        assert_eq!(&f[38..54], &sta_ll);
        assert_eq!(&f[54..56], 80u16.to_be_bytes());
        assert_eq!(&f[56..58], 40000u16.to_be_bytes());
        assert_eq!(f[54 + 12], 0x50);
        assert_eq!(f[54 + 13], 0x14, "RST|ACK");
        assert_eq!(f[54 + 8..54 + 12], 12346u32.to_be_bytes(), "the SYN is acknowledged");
        assert!(valid6(&f, 6));
        assert_eq!(net.tcp_rejects, 1);
    }

    #[test]
    fn malformed_ipv6_is_rejected_before_dispatch() {
        let mut net = VirtualNet::new(false);
        let sta_ll = link_local(&STA6_MAC);
        let good = ip6_frame(58, &sta_ll, &ALL_NODES6, &[133, 0, 0, 0, 0, 0, 0, 0]);
        for len in 0..54 { assert!(net.handle(&good[..len], 1000).is_empty(), "truncated to {len} bytes"); }
        let mut bad = good.clone(); bad[14] = 0x45;                            // an IPv4 header in an IPv6 frame
        assert!(net.handle(&bad, 1000).is_empty());
        let mut bad = good.clone(); bad[14 + 5] = 0xff;                        // payload length past the frame
        assert!(net.handle(&bad, 1000).is_empty());
        let mut bad = good.clone(); bad[14 + 6] = 0;                           // hop-by-hop extension header: not walked
        assert!(net.handle(&bad, 1000).is_empty());
        let mut bad = good.clone(); bad.truncate(14 + 40 + 4);                 // ICMPv6 too short for its header
        assert!(net.handle(&bad, 1000).is_empty());
        assert_eq!((net.ra_answers, net.na_answers, net.pings6), (0, 0, 0));
        assert_eq!(net.unhandled, 40 + 4, "truncations past the Ethernet header, and the four bad frames");
    }
}
