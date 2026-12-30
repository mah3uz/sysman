// SPDX-License-Identifier: MIT OR GPL-2.0
#include <stdbool.h>
#include <linux/types.h>
#include <linux/bpf.h>
#include <bpf/bpf_helpers.h>
#include <bpf/bpf_tracing.h>
#include <bpf/bpf_core_read.h>
#include <bpf/bpf_endian.h>

#include "sock.bpf.h"

struct counts {
	__u64 rx;
	__u64 tx;
};

struct {
	__uint(type, BPF_MAP_TYPE_HASH);
	__uint(max_entries, 65536);
	__type(key, __u32);
	__type(value, struct counts);
} counts SEC(".maps");

static __always_inline void add(bool rx, long bytes)
{
	__u32 tgid = bpf_get_current_pid_tgid() >> 32;
	struct counts zero = {}, *c;

	if (bytes <= 0)
		return;
	c = bpf_map_lookup_elem(&counts, &tgid);
	if (!c) {
		bpf_map_update_elem(&counts, &tgid, &zero, BPF_NOEXIST);
		c = bpf_map_lookup_elem(&counts, &tgid);
		if (!c)
			return;
	}
	if (rx)
		__sync_fetch_and_add(&c->rx, bytes);
	else
		__sync_fetch_and_add(&c->tx, bytes);
}

SEC("fexit/tcp_sendmsg")
int BPF_PROG(tcp_sendmsg_exit, struct sock *sk, struct msghdr *msg, __u64 size, int ret)
{
	if (!sock_loopback(sk))
		add(false, ret);
	return 0;
}

// Called once per recvmsg with the bytes copied to the reader, in the reader's context.
SEC("fexit/tcp_cleanup_rbuf")
int BPF_PROG(tcp_cleanup_rbuf_exit, struct sock *sk, int copied)
{
	if (!sock_loopback(sk))
		add(true, copied);
	return 0;
}

SEC("fexit/udp_sendmsg")
int BPF_PROG(udp_sendmsg_exit, struct sock *sk, struct msghdr *msg, __u64 len, int ret)
{
	if (!sock_loopback(sk) && !name_loopback(msg))
		add(false, ret);
	return 0;
}

// Linux 5.19 dropped noblock and later kernels addr_len; the loader enables the variant matching the kernel's BTF.
SEC("fexit/udp_recvmsg")
int BPF_PROG(udp_recvmsg_exit, struct sock *sk, struct msghdr *msg, __u64 len, int flags, int ret)
{
	if (!sock_loopback(sk) && !name_loopback(msg))
		add(true, ret);
	return 0;
}

SEC("fexit/udp_recvmsg")
int BPF_PROG(udp_recvmsg_addr_len_exit, struct sock *sk, struct msghdr *msg, __u64 len, int flags, int *addr_len,
	     int ret)
{
	if (!sock_loopback(sk) && !name_loopback(msg))
		add(true, ret);
	return 0;
}

SEC("fexit/udp_recvmsg")
int BPF_PROG(udp_recvmsg_noblock_exit, struct sock *sk, struct msghdr *msg, __u64 len, int noblock, int flags,
	     int *addr_len, int ret)
{
	if (!sock_loopback(sk) && !name_loopback(msg))
		add(true, ret);
	return 0;
}

SEC("fexit/udpv6_sendmsg")
int BPF_PROG(udpv6_sendmsg_exit, struct sock *sk, struct msghdr *msg, __u64 len, int ret)
{
	if (!sock_loopback(sk) && !name_loopback(msg))
		add(false, ret);
	return 0;
}

SEC("fexit/udpv6_recvmsg")
int BPF_PROG(udpv6_recvmsg_exit, struct sock *sk, struct msghdr *msg, __u64 len, int flags, int ret)
{
	if (!sock_loopback(sk) && !name_loopback(msg))
		add(true, ret);
	return 0;
}

SEC("fexit/udpv6_recvmsg")
int BPF_PROG(udpv6_recvmsg_addr_len_exit, struct sock *sk, struct msghdr *msg, __u64 len, int flags, int *addr_len,
	     int ret)
{
	if (!sock_loopback(sk) && !name_loopback(msg))
		add(true, ret);
	return 0;
}

SEC("fexit/udpv6_recvmsg")
int BPF_PROG(udpv6_recvmsg_noblock_exit, struct sock *sk, struct msghdr *msg, __u64 len, int noblock, int flags,
	     int *addr_len, int ret)
{
	if (!sock_loopback(sk) && !name_loopback(msg))
		add(true, ret);
	return 0;
}

// Dropping a process's entry when it exits keeps the map bounded and a reused pid starting from zero.
SEC("tp_btf/sched_process_exit")
int process_exit(void *ctx)
{
	__u64 id = bpf_get_current_pid_tgid();
	__u32 tgid = id >> 32;

	if ((__u32)id == tgid)
		bpf_map_delete_elem(&counts, &tgid);
	return 0;
}

char LICENSE[] SEC("license") = "Dual MIT/GPL";
