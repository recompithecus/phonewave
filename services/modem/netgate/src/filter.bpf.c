// SPDX-License-Identifier: MIT
// Linux UAPI prefix of __sk_buff. No target libc headers needed to cross build.
typedef unsigned int u32;
typedef unsigned long long u64;
struct skb {
    u32 len, pkt_type, mark, queue_mapping, protocol, vlan_present;
    u32 vlan_tci, vlan_proto, priority, ingress_ifindex, ifindex;
};
#define SECTION(s) __attribute__((section(s), used))
struct map_def { u32 type, key_size, value_size, max_entries, flags; };
SECTION("maps") struct map_def metered = {1, sizeof(u32), 1, 128, 0};
SECTION("maps") struct map_def gated = {1, sizeof(u64), 1, 4096, 0};
SECTION("maps") struct map_def drops = {27, 0, 0, 131072, 0};
static long (*emit)(void *, void *, u64, u64) = (void *)130;
static void *(*lookup)(void *, const void *) = (void *)1;
static u64 (*ancestor)(struct skb *, int) = (void *)83;

static inline int blocked(u64 id) {
    unsigned char *seen = lookup(&gated, &id);
    if (!seen)
        return 0;
    // Racing packets can notify twice. Userspace deduplicates by app ID.
    if (!*seen && emit(&drops, &id, sizeof(id), 0) == 0)
        *seen = 1;
    return 1;
}

static inline int allow(struct skb *packet) {
    u32 index = packet->ifindex;
    if (!lookup(&metered, &index))
        return 1;
    // app.slice is level 4. Check both direct scopes and nested scopes,
    // including packets from their descendants.
    u64 id = ancestor(packet, 5);
    if (blocked(id))
        return 0;
    id = ancestor(packet, 6);
    return !blocked(id);
}
SECTION("cgroup_skb/ingress") int incoming(struct skb *packet) { return allow(packet); }
SECTION("cgroup_skb/egress") int outgoing(struct skb *packet) { return allow(packet); }
SECTION("license") char _license[] = "Dual MIT/GPL";
