/* npud's sessions: the dma-buf slots, the shared-memory doorbell thread
 * that runs the graph, and teardown. */
#define _GNU_SOURCE
#include "npud-core.h"

#include <errno.h>
#include <linux/futex.h>
#include <sched.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static inline void cpu_relax(void)
{
#if defined(__aarch64__)
	__asm__ volatile("yield" ::: "memory");
#elif defined(__x86_64__)
	__asm__ volatile("pause" ::: "memory");
#endif
}

static void *doorbell_main(void *arg)
{
	struct session *s = arg;
	struct npud_doorbell *db = s->db;
	/* Elevate priority so NPU dispatch never stalls behind game threads. */
	struct sched_param sp = {.sched_priority = 20};
	pthread_setschedparam(pthread_self(), SCHED_FIFO, &sp);
	uint32_t last_seq = 0;
	uint64_t last_work_ns = 0;
	int last_was_final = 1;

	for (;;) {
		uint32_t seq = __atomic_load_n(&db->req_seq, __ATOMIC_ACQUIRE);
		if (seq == last_seq) {
			if (__atomic_load_n(&db->stop, __ATOMIC_ACQUIRE) || g_stop)
				break;
			/* Hot-spin briefly (up to 250 us) only between strips of the same frame;
			 * after the final strip of a frame, sleep immediately in futex_wait so
			 * idle CPU and heat stay at 0%. */
			if (!last_was_final && now_ns() - last_work_ns < 250000ULL) {
				for (int k = 0; k < 64; k++) {
					cpu_relax();
					if (__atomic_load_n(&db->req_seq, __ATOMIC_ACQUIRE) != last_seq)
						break;
				}
				continue;
			}
			__atomic_store_n(&db->daemon_sleeping, 1u, __ATOMIC_SEQ_CST);
			seq = __atomic_load_n(&db->req_seq, __ATOMIC_SEQ_CST);
			if (seq == last_seq && !__atomic_load_n(&db->stop, __ATOMIC_ACQUIRE) && !g_stop) {
				struct timespec ts = {.tv_sec = 0, .tv_nsec = 200000000L};
				syscall(SYS_futex, &db->req_seq, FUTEX_WAIT, last_seq, &ts, NULL, 0);
			}
			__atomic_store_n(&db->daemon_sleeping, 0u, __ATOMIC_RELEASE);
			if (__atomic_load_n(&db->stop, __ATOMIC_ACQUIRE) || g_stop)
				break;
			seq = __atomic_load_n(&db->req_seq, __ATOMIC_ACQUIRE);
			if (seq == last_seq)
				continue;
		}
		if (__atomic_load_n(&db->stop, __ATOMIC_ACQUIRE) || g_stop)
			break;

		uint32_t slot = __atomic_load_n(&db->slot, __ATOMIC_RELAXED);
		if (slot >= s->n_slots) {
			db->status = -EINVAL;
			db->time_ns = 0;
			last_was_final = 1;
		} else {
			pthread_mutex_lock(&g_exec_mu);
			set_burst(1);
			uint64_t t0 = now_ns();
			Qnn_ErrorHandle_t e = g_q.graphExecute(s->graph, &s->tin[slot], 1,
							       &s->tout[slot], 1, NULL, NULL);
			uint64_t dt = now_ns() - t0;
			g_last_run = now_sec();
			pthread_mutex_unlock(&g_exec_mu);
			db->time_ns = dt;
			if (e != QNN_SUCCESS) {
				fprintf(stderr, "npud: doorbell graphExecute failed: %lu\n", (unsigned long)e);
				db->status = -EIO;
			} else {
				db->status = 0;
				s->frames++;
			}
			last_was_final = (slot + 1u >= s->n_slots);
		}
		last_seq = seq;
		last_work_ns = now_ns();
		__atomic_store_n(&db->rsp_seq, seq, __ATOMIC_SEQ_CST);
		if (__atomic_load_n(&db->client_sleeping, __ATOMIC_SEQ_CST))
			syscall(SYS_futex, &db->rsp_seq, FUTEX_WAKE, 1, NULL, NULL, 0);
	}
	return NULL;
}

void session_reset_fds(struct session *s)
{
	for (uint32_t i = 0; i < NPUD_MAX_SLOTS; i++) {
		s->tensor_fd[i] = -1;
		s->head_fd[i] = -1;
	}
	s->db_fd = -1;
}

void session_destroy(struct session *s)
{
	if (!s->active)
		return;
	if (s->db_running && s->db) {
		__atomic_store_n(&s->db->stop, 1u, __ATOMIC_RELEASE);
		__atomic_fetch_add(&s->db->req_seq, 1u, __ATOMIC_RELEASE);
		syscall(SYS_futex, &s->db->req_seq, FUTEX_WAKE, 1, NULL, NULL, 0);
		pthread_join(s->db_thread, NULL);
		s->db_running = 0;
	}
	if (s->db) {
		munmap(s->db, 4096);
		s->db = NULL;
	}
	if (s->db_fd >= 0) {
		close(s->db_fd);
		s->db_fd = -1;
	}
	for (uint32_t i = 0; i < s->n_slots; i++) {
		if (g_q.memDeRegister) {
			if (s->tensor_mem[i])
				g_q.memDeRegister(&s->tensor_mem[i], 1);
			if (s->head_mem[i])
				g_q.memDeRegister(&s->head_mem[i], 1);
		}
	}
	if (s->ctx)
		g_q.contextFree(s->ctx, NULL);
	for (uint32_t i = 0; i < s->n_slots; i++) {
		if (s->tensor_map[i]) {
			g_remote_register_buf(s->tensor_map[i], (int)s->alloc_tensor, -1);
			munmap(s->tensor_map[i], s->alloc_tensor);
		}
		if (s->head_map[i]) {
			g_remote_register_buf(s->head_map[i], (int)s->alloc_head, -1);
			munmap(s->head_map[i], s->alloc_head);
		}
		if (s->tensor_fd[i] >= 0)
			close(s->tensor_fd[i]);
		if (s->head_fd[i] >= 0)
			close(s->head_fd[i]);
	}
	fprintf(stderr, "npud: closed session %ux%u x%u (%llu runs)\n",
		s->tw, s->th, s->n_slots, (unsigned long long)s->frames);
	memset(s, 0, sizeof(*s));
	session_reset_fds(s);
}

/* Allocates and registers s->n_slots input and output dma-bufs of
 * s->alloc_tensor and s->alloc_head bytes and binds them to the tensor
 * templates. On failure the session is destroyed. */
int session_alloc_slots(struct session *s, Qnn_DataType_t in_dt, Qnn_DataType_t out_dt)
{
	for (uint32_t i = 0; i < s->n_slots; i++) {
		s->tensor_fd[i] = heap_alloc(s->alloc_tensor, &s->tensor_map[i]);
		if (s->tensor_fd[i] < 0) {
			int e = s->tensor_fd[i];
			s->tensor_fd[i] = -1;
			session_destroy(s);
			return e;
		}
		s->head_fd[i] = heap_alloc(s->alloc_head, &s->head_map[i]);
		if (s->head_fd[i] < 0) {
			int e = s->head_fd[i];
			s->head_fd[i] = -1;
			session_destroy(s);
			return e;
		}
		int rc = mem_register(s->ctx, s->tensor_fd[i], s->tensor_map[i], s->alloc_tensor,
				      s->in_dims, in_dt, &s->tensor_mem[i]);
		if (rc < 0) {
			session_destroy(s);
			return rc;
		}
		rc = mem_register(s->ctx, s->head_fd[i], s->head_map[i], s->alloc_head,
				  s->out_dims, out_dt, &s->head_mem[i]);
		if (rc < 0) {
			session_destroy(s);
			return rc;
		}
		s->tin[i] = s->tin_tpl;
		s->tin[i].v1.memType = QNN_TENSORMEMTYPE_MEMHANDLE;
		s->tin[i].v1.memHandle = s->tensor_mem[i];
		s->tout[i] = s->tout_tpl;
		s->tout[i].v1.memType = QNN_TENSORMEMTYPE_MEMHANDLE;
		s->tout[i].v1.memHandle = s->head_mem[i];
	}
	return 0;
}

/* Maps the 4 KB doorbell page (a memfd) and starts the thread that runs the
 * graph on each doorbell kick. On failure the session is destroyed. */
int session_start_doorbell(struct session *s, const char *memfd_name)
{
	s->db_fd = memfd_create(memfd_name, MFD_CLOEXEC);
	if (s->db_fd < 0 || ftruncate(s->db_fd, 4096) < 0) {
		int e = -errno;
		session_destroy(s);
		return e;
	}
	s->db = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, s->db_fd, 0);
	if (s->db == MAP_FAILED) {
		int e = -errno;
		s->db = NULL;
		session_destroy(s);
		return e;
	}
	memset(s->db, 0, sizeof(*s->db));
	if (pthread_create(&s->db_thread, NULL, doorbell_main, s) != 0) {
		session_destroy(s);
		return -ENOMEM;
	}
	s->db_running = 1;
	return 0;
}
