/* npud: Hexagon NPU daemon for live FSR 4.1.1 INT8 upscaling.
 *
 * Listens on abstract Unix socket "\0denial-npud" and on /run/npud/socket
 * (npud-listen.c), compiles/caches QNN HTP graphs for arbitrary output
 * resolutions (tw, th divisible by 4), allocates
 * zero-copy /dev/dma_heap/system dma-bufs shared with the client via
 * SCM_RIGHTS, and manages HTP burst power voting with idle release.
 */
#define _GNU_SOURCE
#include "npud-core.h"
#include "npud-ctx.h"
#include "npud-listen.h"

#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

volatile sig_atomic_t g_stop = 0;
char g_cache_dir[512] = "/var/cache/npud";
/* Set from the command line (main). */
const char *g_fsr4_weights, *g_fg_weights;
static const char *g_qnn_dir;
/* The filesystem socket and its group; --socket '' turns it off. */
static const char *g_sock_path = NPUD_SOCK_PATH, *g_sock_group = "fastrpc";

struct client {
	int fd;
	struct session sess;
	struct ctx_set ctxs;
};

static void on_sig(int sig)
{
	(void)sig;
	g_stop = 1;
}

/* The ops of protocol versions 1 and 2: PING and the game sessions. */
static int handle_req(struct client *cl, const struct npud_req *r)
{
	struct npud_req req = *r;
	int rc;

	struct npud_rsp rsp;
	memset(&rsp, 0, sizeof(rsp));
	rsp.version = NPUD_PROTO_VERSION;

	switch (req.op) {
	case NPUD_OP_PING:
		rsp.status = 0;
		return send_rsp_fds(cl->fd, &rsp, NULL, 0);

	case NPUD_OP_INIT_FSR4:
	case NPUD_OP_INIT_FSR4_STRIP: {
		int is_strip = (req.op == NPUD_OP_INIT_FSR4_STRIP);
		uint32_t wlen = req.flags & 0x00ffffffu;
		uint32_t n_slots = is_strip ? ((req.flags >> 24) & 0xffu) : 1u;
		if (n_slots == 0)
			n_slots = 1u;
		uint8_t *wbuf = malloc(NPUD_FSR4_WEIGHTS_SIZE);
		if (!wbuf) {
			rsp.status = -ENOMEM;
			return send_rsp_fds(cl->fd, &rsp, NULL, 0);
		}
		if (wlen == NPUD_FSR4_WEIGHTS_SIZE) {
			rc = read_full(cl->fd, wbuf, NPUD_FSR4_WEIGHTS_SIZE);
			if (rc < 0) {
				free(wbuf);
				return rc;
			}
		} else if (wlen == 0) {
			rc = load_default_weights(wbuf, NPUD_FSR4_WEIGHTS_SIZE);
			if (rc < 0) {
				free(wbuf);
				rsp.status = rc;
				return send_rsp_fds(cl->fd, &rsp, NULL, 0);
			}
		} else {
			free(wbuf);
			rsp.status = -EINVAL;
			return send_rsp_fds(cl->fd, &rsp, NULL, 0);
		}

		uint64_t elapsed = 0;
		rc = session_init(&cl->sess, req.tw, req.th, n_slots, is_strip, wbuf, NPUD_FSR4_WEIGHTS_SIZE, &elapsed);
		free(wbuf);
		rsp.status = rc;
		if (rc < 0)
			return send_rsp_fds(cl->fd, &rsp, NULL, 0);

		rsp.tensor_bytes = cl->sess.tensor_bytes;
		rsp.head_bytes = cl->sess.head_bytes;
		rsp.alloc_tensor = cl->sess.alloc_tensor;
		rsp.alloc_head = cl->sess.alloc_head;
		rsp.time_ns = elapsed;
		int fds[NPUD_MAX_SLOTS * 2 + 1];
		int nfds = 0;
		for (uint32_t i = 0; i < n_slots; i++)
			fds[nfds++] = cl->sess.tensor_fd[i];
		for (uint32_t i = 0; i < n_slots; i++)
			fds[nfds++] = cl->sess.head_fd[i];
		if (is_strip)
			fds[nfds++] = cl->sess.db_fd;
		return send_rsp_fds(cl->fd, &rsp, fds, nfds);
	}

	case NPUD_OP_INIT_FG: {
		size_t wlen = 0;
		uint8_t *wbuf = load_default_fg_weights(&wlen);
		if (!wbuf) {
			rsp.status = -ENOENT;
			return send_rsp_fds(cl->fd, &rsp, NULL, 0);
		}
		uint64_t elapsed = 0;
		rc = session_init_fg(&cl->sess, req.tw, req.th, wbuf, wlen, &elapsed);
		free(wbuf);
		rsp.status = rc;
		if (rc < 0)
			return send_rsp_fds(cl->fd, &rsp, NULL, 0);

		rsp.tensor_bytes = cl->sess.tensor_bytes;
		rsp.head_bytes = cl->sess.head_bytes;
		rsp.alloc_tensor = cl->sess.alloc_tensor;
		rsp.alloc_head = cl->sess.alloc_head;
		rsp.time_ns = elapsed;
		int fds[3] = {cl->sess.tensor_fd[0], cl->sess.head_fd[0], cl->sess.db_fd};
		return send_rsp_fds(cl->fd, &rsp, fds, 3);
	}

	case NPUD_OP_RUN: {
		if (!cl->sess.active) {
			rsp.status = -EINVAL;
			return send_rsp_fds(cl->fd, &rsp, NULL, 0);
		}
		pthread_mutex_lock(&g_exec_mu);
		set_burst(1);
		uint64_t t0 = now_ns();
		Qnn_ErrorHandle_t e = g_q.graphExecute(cl->sess.graph, &cl->sess.tin[0], 1,
						       &cl->sess.tout[0], 1, NULL, NULL);
		rsp.time_ns = now_ns() - t0;
		g_last_run = now_sec();
		pthread_mutex_unlock(&g_exec_mu);
		if (e != QNN_SUCCESS) {
			fprintf(stderr, "npud: graphExecute failed: %lu\n", (unsigned long)e);
			rsp.status = -EIO;
		} else {
			cl->sess.frames++;
			rsp.status = 0;
		}
		return send_rsp_fds(cl->fd, &rsp, NULL, 0);
	}

	default:
		rsp.status = -ENOSYS;
		return send_rsp_fds(cl->fd, &rsp, NULL, 0);
	}
}

/* Serves one request. rt_busy: a game session holds the NPU. */
static int handle_client(struct client *cl, int rt_busy)
{
	struct npud_req req;
	int passed_fd = -1;
	int rc = recv_req(cl->fd, &req, &passed_fd);
	if (rc < 0)
		return rc;
	switch (req.op) {
	case NPUD_OP_CTX_LOAD:
		rc = ctx_handle_load(cl->fd, &cl->ctxs, &req, passed_fd, rt_busy);
		break;
	case NPUD_OP_CTX_RUN:
		rc = ctx_handle_run(cl->fd, &cl->ctxs, &req, rt_busy);
		break;
	case NPUD_OP_CTX_UNLOAD:
		rc = ctx_handle_unload(cl->fd, &cl->ctxs, &req);
		break;
	default:
		rc = handle_req(cl, &req);
		break;
	}
	if (passed_fd >= 0)
		close(passed_fd);
	return rc;
}

/* 1 while any connection holds an FSR 4 or frame-generation session. */
static int rt_session_active(const struct client *clients)
{
	for (int i = 0; i < MAX_CLIENTS; i++) {
		if (clients[i].fd >= 0 && clients[i].sess.active)
			return 1;
	}
	return 0;
}

/* Closes a connection and frees what it holds. */
static void drop_client(struct client *cl)
{
	session_destroy(&cl->sess);
	ctx_unload_all(&cl->ctxs);
	close(cl->fd);
	cl->fd = -1;
}

/* Listens on the filesystem socket next to the abstract one, for clients
 * in sandboxes that block abstract sockets. npud runs without it when the
 * bind fails (no directory, unknown group): the abstract socket stays. */
static void listen_path_or_warn(struct npud_path_listener *pl)
{
	pl->fd = -1;
	if (!g_sock_path[0])
		return;
	int rc = npud_listen_path(pl, g_sock_path, g_sock_group, MAX_CLIENTS);
	if (rc < 0)
		fprintf(stderr, "npud: bind %s (group %s) failed: %s; listening on @%s only\n",
			g_sock_path, g_sock_group, strerror(-rc), NPUD_SOCK_NAME);
}

/* Accepts one connection on lfd into a free client slot. */
static void accept_client(int lfd, struct client *clients)
{
	int cfd = accept4(lfd, NULL, NULL, SOCK_CLOEXEC);
	if (cfd < 0)
		return;
	int slot = -1;
	for (int i = 0; i < MAX_CLIENTS; i++) {
		if (clients[i].fd < 0) {
			slot = i;
			break;
		}
	}
	if (slot < 0) {
		fprintf(stderr, "npud: too many clients, rejecting\n");
		close(cfd);
	} else {
		clients[slot].fd = cfd;
		fprintf(stderr, "npud: client connected (slot %d)\n", slot);
	}
}

int main(int argc, char **argv)
{
	/* npud [--cache DIR] [--qnn DIR] [--fsr4-weights FILE] [--fg-weights FILE]
	 *      [--socket PATH] [--socket-group GROUP] [--models DIR]... */
	for (int i = 1; i < argc; i += 2) {
		if (i + 1 >= argc)
			goto usage;
		if (!strcmp(argv[i], "--cache"))
			snprintf(g_cache_dir, sizeof(g_cache_dir), "%s", argv[i + 1]);
		else if (!strcmp(argv[i], "--qnn"))
			g_qnn_dir = argv[i + 1];
		else if (!strcmp(argv[i], "--fsr4-weights"))
			g_fsr4_weights = argv[i + 1];
		else if (!strcmp(argv[i], "--fg-weights"))
			g_fg_weights = argv[i + 1];
		else if (!strcmp(argv[i], "--socket"))
			g_sock_path = argv[i + 1];
		else if (!strcmp(argv[i], "--socket-group"))
			g_sock_group = argv[i + 1];
		else if (!strcmp(argv[i], "--models")) {
			if (ctx_add_model_dir(argv[i + 1]) < 0)
				goto usage;
		}
		else
			goto usage;
	}
	signal(SIGPIPE, SIG_IGN);
	signal(SIGINT, on_sig);
	signal(SIGTERM, on_sig);

	ensure_dir(g_cache_dir);

	if (init_qnn(g_qnn_dir) < 0)
		return 1;
	ctx_init(g_qnn_dir);

	int lfd = npud_listen_abstract(NPUD_SOCK_NAME, MAX_CLIENTS);
	if (lfd < 0) {
		fprintf(stderr, "npud: bind @%s failed: %s\n",
			NPUD_SOCK_NAME, strerror(-lfd));
		return 1;
	}
	struct npud_path_listener pl;
	listen_path_or_warn(&pl);
	char dirs[600];
	ctx_model_dirs_str(dirs, sizeof(dirs));
	fprintf(stderr, "npud: ready on @%s%s%s (cache: %s; models: %s)\n",
		NPUD_SOCK_NAME, pl.fd >= 0 ? " and " : "", pl.fd >= 0 ? pl.path : "",
		g_cache_dir, dirs);

	struct client clients[MAX_CLIENTS];
	for (int i = 0; i < MAX_CLIENTS; i++) {
		memset(&clients[i], 0, sizeof(clients[i]));
		clients[i].fd = -1;
		session_reset_fds(&clients[i].sess);
	}

	while (!g_stop) {
		struct pollfd pfds[2 + MAX_CLIENTS];
		int idx_map[2 + MAX_CLIENTS];
		nfds_t nfds = 0;

		/* poll ignores a negative fd: no filesystem socket. */
		pfds[nfds].fd = lfd;
		pfds[nfds].events = POLLIN;
		idx_map[nfds++] = -1;
		pfds[nfds].fd = pl.fd;
		pfds[nfds].events = POLLIN;
		idx_map[nfds++] = -1;

		for (int i = 0; i < MAX_CLIENTS; i++) {
			if (clients[i].fd >= 0) {
				pfds[nfds].fd = clients[i].fd;
				pfds[nfds].events = POLLIN;
				idx_map[nfds++] = i;
			}
		}

		int timeout_ms = g_burst_active ? 500 : -1;
		int pr = poll(pfds, nfds, timeout_ms);
		if (pr < 0) {
			if (errno == EINTR)
				continue;
			perror("npud: poll");
			break;
		}

		pthread_mutex_lock(&g_exec_mu);
		if (g_burst_active && (now_sec() - g_last_run) > IDLE_POWER_DROP_SEC)
			set_burst(0);
		pthread_mutex_unlock(&g_exec_mu);

		if (pr == 0)
			continue;

		if (pfds[0].revents & POLLIN)
			accept_client(lfd, clients);
		if (pfds[1].revents & POLLIN)
			accept_client(pl.fd, clients);

		for (nfds_t k = 2; k < nfds; k++) {
			if (!(pfds[k].revents & (POLLIN | POLLHUP | POLLERR)))
				continue;
			int i = idx_map[k];
			if (handle_client(&clients[i], rt_session_active(clients)) < 0)
				drop_client(&clients[i]);
		}
	}

	for (int i = 0; i < MAX_CLIENTS; i++) {
		if (clients[i].fd >= 0)
			drop_client(&clients[i]);
	}
	close(lfd);
	npud_close_path(&pl);
	set_burst(0);
	if (g_has_perf && g_perf.destroyPowerConfigId)
		g_perf.destroyPowerConfigId(g_power_id);
	if (g_dev && g_q.deviceFree)
		g_q.deviceFree(g_dev);
	if (g_be && g_q.backendFree)
		g_q.backendFree(g_be);
	fprintf(stderr, "npud: shutdown complete\n");
	return 0;
usage:
	fprintf(stderr, "usage: npud [--cache DIR] [--qnn DIR] [--fsr4-weights FILE] [--fg-weights FILE]\n"
			"            [--socket PATH] [--socket-group GROUP] [--models DIR]...\n");
	return 2;
}
