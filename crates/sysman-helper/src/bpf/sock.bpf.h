// SPDX-License-Identifier: MIT OR GPL-2.0
#pragma once

#define AF_INET 2
#define AF_INET6 10
#define MSG_PEEK 2
#define MSG_ERRQUEUE 0x2000

// Only the fields read here; CO-RE finds them in the running kernel's layout through BTF.
struct in6_addr {
	union {
		__u32 u6_addr32[4];
	} in6_u;
} __attribute__((preserve_access_index));

struct sock_common {
	__be32 skc_daddr;
	__be32 skc_rcv_saddr;
	unsigned short skc_family;
	struct in6_addr skc_v6_daddr;
	struct in6_addr skc_v6_rcv_saddr;
	__be16 skc_dport;
	__u16 skc_num;
	unsigned char skc_state;
	unsigned long skc_flags;
} __attribute__((preserve_access_index));

struct sock {
	struct sock_common __sk_common;
	__u16 sk_protocol;
	__u8 sk_userlocks;
} __attribute__((preserve_access_index));

struct msghdr {
	void *msg_name;
} __attribute__((preserve_access_index));

static __always_inline bool v4_loopback(__be32 addr)
{
	return (bpf_ntohl(addr) >> 24) == 127;
}

static __always_inline bool v6_loopback(const __u32 *a)
{
	if (a[0] || a[1])
		return false;
	if (!a[2])
		return a[3] == bpf_htonl(1);
	return a[2] == bpf_htonl(0xffff) && v4_loopback(a[3]);
}

// A socket bound to or connected to a loopback address only ever talks to this machine.
static __always_inline bool sock_loopback(struct sock *sk)
{
	__u16 family = BPF_CORE_READ(sk, __sk_common.skc_family);
	struct in6_addr a = {};

	if (family == AF_INET)
		return v4_loopback(BPF_CORE_READ(sk, __sk_common.skc_daddr)) ||
		       v4_loopback(BPF_CORE_READ(sk, __sk_common.skc_rcv_saddr));
	if (family != AF_INET6)
		return false;
	bpf_core_read(&a, sizeof(a), &sk->__sk_common.skc_v6_daddr);
	if (v6_loopback(a.in6_u.u6_addr32))
		return true;
	bpf_core_read(&a, sizeof(a), &sk->__sk_common.skc_v6_rcv_saddr);
	return v6_loopback(a.in6_u.u6_addr32);
}

// udpv6_sendmsg hands datagrams to an IPv4 peer on to udp_sendmsg, and both programs would count them.
static __always_inline bool sent_by_v6(struct sock *sk)
{
	return BPF_CORE_READ(sk, __sk_common.skc_family) == AF_INET6;
}

// What is peeked at is read again, and the error queue returns what was sent.
static __always_inline bool takes_data(int flags)
{
	return !(flags & (MSG_PEEK | MSG_ERRQUEUE));
}

// An unconnected UDP socket names its peer per message, in a kernel copy of the sockaddr.
static __always_inline bool name_loopback(struct msghdr *msg)
{
	void *name = BPF_CORE_READ(msg, msg_name);
	__u16 family = 0;
	__u32 a[4] = {};

	if (!name || bpf_probe_read_kernel(&family, sizeof(family), name))
		return false;
	if (family == AF_INET)
		return !bpf_probe_read_kernel(&a[0], 4, name + 4) && v4_loopback(a[0]);
	if (family == AF_INET6)
		return !bpf_probe_read_kernel(a, 16, name + 8) && v6_loopback(a);
	return false;
}
