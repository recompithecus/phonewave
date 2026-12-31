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
struct rule { u64 token, front, stop, ceiling; };
struct count { u64 front, total; };
SECTION("maps") struct map_def rules = {1, sizeof(u64), sizeof(struct rule), 4096, 0};
SECTION("maps") struct map_def counts = {1, sizeof(u64), sizeof(struct count), 16384, 0};
SECTION("maps") struct map_def drops = {27, 0, 0, 131072, 0};
static long (*emit)(void *, void *, u64, u64) = (void *)130;
static void *(*lookup)(void *, const void *) = (void *)1;
static u64 (*ancestor)(struct skb *, int) = (void *)83;

static inline int allow(struct skb *packet) {
    u32 index = packet->ifindex;
    if (!lookup(&metered, &index))
        return 1;
    u64 id = ancestor(packet, 6);
    struct rule *rule = lookup(&rules, &id);
    if (!rule) {
        id = ancestor(packet, 5);
        rule = lookup(&rules, &id);
    }
    if (!rule)
        return 1;
    if (rule->stop)
        return 0;
    u64 token = rule->token;
    struct count *count = lookup(&counts, &token);
    if (!count)
        return 1;
    u64 before = count->total;
    if (before >= rule->ceiling)
        return 0;
    u64 len = packet->len;
    // Fixed offsets: clang otherwise folds the two atomics into a variable pointer.
    __sync_fetch_and_add(&count->total, len);
    if (rule->front)
        __sync_fetch_and_add(&count->front, len);
    if (count->total >= rule->ceiling)
        emit(&drops, &token, sizeof(token), 0);
    return 1;
}
SECTION("cgroup_skb/ingress") int incoming(struct skb *packet) { return allow(packet); }
SECTION("cgroup_skb/egress") int outgoing(struct skb *packet) { return allow(packet); }
SECTION("license") char _license[] = "Dual MIT/GPL";
