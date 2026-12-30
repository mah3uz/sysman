// SPDX-License-Identifier: MIT OR GPL-2.0
#include <stdbool.h>
#include <linux/types.h>
#include <linux/bpf.h>
#include <bpf/bpf_helpers.h>
#include <bpf/bpf_tracing.h>
#include <bpf/bpf_core_read.h>
#include <bpf/bpf_endian.h>

#include "sock.bpf.h"

#define IPPROTO_TCP 6
#define IPPROTO_UDP 17
#define TCP_SYN_SENT 2
#define TCP_SYN_RECV 3
#define TCP_CLOSE 7
#define SOCK_DONE 1
#define SOCK_BINDPORT_LOCK 8
#define COMM_LEN 16
#define MAX_FLOWS 16384

struct tcp_sock {
	__u64 bytes_received;
	__u64 bytes_sent;
	__u64 bytes_retrans;
} __attribute__((preserve_access_index));

struct task_struct {
	struct task_struct *group_leader;
	__u64 start_boottime;
	char comm[COMM_LEN];
} __attribute__((preserve_access_index));

struct flow_key {
	__u64 start_ns;
	__u32 pid;
	__u32 uid;
	// IPv4 as ::ffff:a.b.c.d
	__u32 remote[4];
	__u16 port;
	__u8 protocol;
	__u8 incoming;
	__u32 zero;
};

struct flow {
	__u64 since_ns;
	__u64 connections;
	__u64 closed;
	__u64 failed;
	__u64 rx;
	__u64 tx;
	char comm[COMM_LEN];
};

struct conn {
	struct flow_key key;
	char comm[COMM_LEN];
};

struct {
	__uint(type, BPF_MAP_TYPE_LRU_HASH);
	__uint(max_entries, MAX_FLOWS);
	__type(key, struct flow_key);
	__type(value, struct flow);
} flows SEC(".maps");

// Entries ever put in flows; nothing deletes one, so those no longer there were evicted.
struct {
	__uint(type, BPF_MAP_TYPE_ARRAY);
	__uint(max_entries, 1);
	__type(key, __u32);
	__type(value, __u64);
} created SEC(".maps");

// Open TCP connections by socket address, with the process that made or accepted each: a close runs in any context.
struct {
	__uint(type, BPF_MAP_TYPE_LRU_HASH);
	__uint(max_entries, MAX_FLOWS);
	__type(key, __u64);
	__type(value, struct conn);
} conns SEC(".maps");

static __always_inline void read_comm(char *comm)
{
	struct task_struct *task = (void *)bpf_get_current_task();
	struct task_struct *leader = BPF_CORE_READ(task, group_leader);

	bpf_core_read_str(comm, COMM_LEN, &leader->comm);
}

static __always_inline void set_process(struct flow_key *key)
{
	struct task_struct *task = (void *)bpf_get_current_task();

	key->start_ns = BPF_CORE_READ(task, group_leader, start_boottime);
	key->pid = bpf_get_current_pid_tgid() >> 32;
	key->uid = bpf_get_current_uid_gid();
}

static __always_inline void set_v4(struct flow_key *key, __be32 addr)
{
	key->remote[0] = 0;
	key->remote[1] = 0;
	key->remote[2] = bpf_htonl(0xffff);
	key->remote[3] = addr;
}

static __always_inline void set_peer(struct flow_key *key, struct sock *sk)
{
	if (BPF_CORE_READ(sk, __sk_common.skc_family) == AF_INET)
		set_v4(key, BPF_CORE_READ(sk, __sk_common.skc_daddr));
	else
		bpf_core_read(key->remote, sizeof(key->remote), &sk->__sk_common.skc_v6_daddr);
	key->port = bpf_ntohs(BPF_CORE_READ(sk, __sk_common.skc_dport));
}

// comm is null when the current process owns the flow.
static __always_inline struct flow *get_flow(struct flow_key *key, const char *comm)
{
	struct flow *f = bpf_map_lookup_elem(&flows, key);
	struct flow new = {};
	__u32 zero = 0;
	__u64 *n;

	if (f)
		return f;
	new.since_ns = bpf_ktime_get_ns();
	if (comm)
		__builtin_memcpy(new.comm, comm, COMM_LEN);
	else
		read_comm(new.comm);
	if (!bpf_map_update_elem(&flows, key, &new, BPF_NOEXIST)) {
		n = bpf_map_lookup_elem(&created, &zero);
		if (n)
			__sync_fetch_and_add(n, 1);
	}
	return bpf_map_lookup_elem(&flows, key);
}

static __always_inline void closed(struct sock *sk, struct conn *c, bool failed)
{
	struct tcp_sock *tp = (struct tcp_sock *)sk;
	__u64 rx = BPF_CORE_READ(tp, bytes_received);
	__u64 tx = BPF_CORE_READ(tp, bytes_sent);
	__u64 again = BPF_CORE_READ(tp, bytes_retrans);
	struct flow *f = get_flow(&c->key, c->comm);

	if (!f)
		return;
	// the peer's FIN takes a sequence number, which bytes_received counts as a byte
	if (rx && (BPF_CORE_READ(sk, __sk_common.skc_flags) & (1UL << SOCK_DONE)))
		rx--;
	__sync_fetch_and_add(&f->closed, 1);
	if (failed)
		__sync_fetch_and_add(&f->failed, 1);
	__sync_fetch_and_add(&f->rx, rx);
	__sync_fetch_and_add(&f->tx, tx > again ? tx - again : 0);
}

// Runs in the process that connects or accepts, the only moment its owner is certain.
static __always_inline void opened(struct sock *sk, bool incoming)
{
	__u64 id = (__u64)sk;
	struct conn c = {};
	struct flow *f;

	if (sock_loopback(sk)) {
		bpf_map_delete_elem(&conns, &id);
		return;
	}
	set_process(&c.key);
	set_peer(&c.key, sk);
	if (incoming)
		c.key.port = BPF_CORE_READ(sk, __sk_common.skc_num);
	c.key.protocol = IPPROTO_TCP;
	c.key.incoming = incoming;
	read_comm(c.comm);
	f = get_flow(&c.key, c.comm);
	if (f)
		__sync_fetch_and_add(&f->connections, 1);
	// a connection the peer reset before it was accepted is already closed and will not close again
	if (incoming && BPF_CORE_READ(sk, __sk_common.skc_state) == TCP_CLOSE)
		closed(sk, &c, false);
	else
		bpf_map_update_elem(&conns, &id, &c, BPF_ANY);
}

static __always_inline bool is_tcp(struct sock *sk)
{
	return BPF_CORE_READ_BITFIELD_PROBED(sk, sk_protocol) == IPPROTO_TCP;
}

SEC("tp_btf/inet_sock_set_state")
int BPF_PROG(tcp_state, struct sock *sk, int oldstate, int newstate)
{
	__u64 id = (__u64)sk;
	struct conn *c;

	if (newstate != TCP_SYN_SENT && newstate != TCP_SYN_RECV && newstate != TCP_CLOSE)
		return 0;
	if (!is_tcp(sk))
		return 0;
	if (newstate == TCP_SYN_SENT) {
		opened(sk, false);
	} else if (newstate == TCP_CLOSE) {
		c = bpf_map_lookup_elem(&conns, &id);
		if (c) {
			closed(sk, c, oldstate == TCP_SYN_SENT);
			bpf_map_delete_elem(&conns, &id);
		}
	} else if (oldstate != TCP_SYN_SENT) {
		// a new incoming socket may reuse the address of one whose close was missed
		bpf_map_delete_elem(&conns, &id);
	}
	return 0;
}

static __always_inline int accepted(struct sock *sk)
{
	if (sk && is_tcp(sk))
		opened(sk, true);
	return 0;
}

// Linux 6.10 replaced the last three arguments with one; the loader enables the variant matching the kernel's BTF.
SEC("fexit/inet_csk_accept")
int BPF_PROG(tcp_accept_exit, struct sock *sk, void *arg, struct sock *ret)
{
	return accepted(ret);
}

SEC("fexit/inet_csk_accept")
int BPF_PROG(tcp_accept_flags_exit, struct sock *sk, int flags, int *err, bool kern, struct sock *ret)
{
	return accepted(ret);
}

static __always_inline bool v4_mapped(const __u32 *a)
{
	return !a[0] && !a[1] && a[2] == bpf_htonl(0xffff);
}

// The peer of one datagram: the address given with it, else the connected one, else unspecified.
static __always_inline void set_datagram_peer(struct flow_key *key, struct sock *sk, struct msghdr *msg)
{
	void *name = BPF_CORE_READ(msg, msg_name);
	__u16 family = 0;
	__be16 port = 0;
	__be32 addr = 0;

	if (name)
		bpf_probe_read_kernel(&family, sizeof(family), name);
	if (family == AF_INET) {
		bpf_probe_read_kernel(&addr, sizeof(addr), name + 4);
		set_v4(key, addr);
	} else if (family == AF_INET6) {
		bpf_probe_read_kernel(key->remote, sizeof(key->remote), name + 8);
	} else {
		set_peer(key, sk);
		return;
	}
	bpf_probe_read_kernel(&port, sizeof(port), name + 2);
	key->port = bpf_ntohs(port);
}

static __always_inline int datagram(struct sock *sk, struct msghdr *msg, bool rx, bool v6_send, int bytes)
{
	struct flow_key key = {};
	struct flow *f = NULL;
	__u16 port;

	if (bytes <= 0 || sock_loopback(sk) || name_loopback(msg))
		return 0;
	set_datagram_peer(&key, sk, msg);
	// udpv6_sendmsg hands these to udp_sendmsg, whose own program counts them
	if (v6_send && v4_mapped(key.remote))
		return 0;
	set_process(&key);
	key.protocol = IPPROTO_UDP;
	// Only a port the program chose can be a service; there, whoever is seen to speak first is the client.
	if (BPF_CORE_READ_BITFIELD_PROBED(sk, sk_userlocks) & SOCK_BINDPORT_LOCK) {
		port = key.port;
		key.incoming = !rx;
		if (!rx)
			key.port = BPF_CORE_READ(sk, __sk_common.skc_num);
		f = bpf_map_lookup_elem(&flows, &key);
		if (!f) {
			key.incoming = rx;
			key.port = rx ? BPF_CORE_READ(sk, __sk_common.skc_num) : port;
		}
	}
	if (!f)
		f = get_flow(&key, NULL);
	if (!f)
		return 0;
	if (rx)
		__sync_fetch_and_add(&f->rx, bytes);
	else
		__sync_fetch_and_add(&f->tx, bytes);
	return 0;
}

SEC("fexit/udp_sendmsg")
int BPF_PROG(flow_udp_sendmsg_exit, struct sock *sk, struct msghdr *msg, __u64 len, int ret)
{
	return datagram(sk, msg, false, false, ret);
}

SEC("fexit/udpv6_sendmsg")
int BPF_PROG(flow_udpv6_sendmsg_exit, struct sock *sk, struct msghdr *msg, __u64 len, int ret)
{
	return datagram(sk, msg, false, true, ret);
}

// The variants of udp_recvmsg that net.bpf.c describes.
#define RECVMSG(func, variant, ...)                                                                                    \
	SEC("fexit/" #func)                                                                                            \
	int BPF_PROG(flow_##func##variant, struct sock *sk, struct msghdr *msg, __u64 len, __VA_ARGS__, int ret)       \
	{                                                                                                              \
		return datagram(sk, msg, true, false, ret);                                                            \
	}

RECVMSG(udp_recvmsg, _exit, int flags)
RECVMSG(udp_recvmsg, _addr_len_exit, int flags, int *addr_len)
RECVMSG(udp_recvmsg, _noblock_exit, int noblock, int flags, int *addr_len)
RECVMSG(udpv6_recvmsg, _exit, int flags)
RECVMSG(udpv6_recvmsg, _addr_len_exit, int flags, int *addr_len)
RECVMSG(udpv6_recvmsg, _noblock_exit, int noblock, int flags, int *addr_len)

char LICENSE[] SEC("license") = "Dual MIT/GPL";
