/* npud's internal declarations: the session, the QNN state, and the helpers
 * the daemon's files share. Clients use npud-proto.h only. */
#ifndef NPUD_CORE_H
#define NPUD_CORE_H

#include "npud-proto.h"

#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "HTP/QnnHtpDevice.h"
#include "QnnInterface.h"
#include "QnnTypes.h"

#define MAX_CLIENTS 8
#define IDLE_POWER_DROP_SEC 2.0

struct cache_head {
	char magic[8];
	uint64_t weights_hash;
	uint32_t tw, th;
	uint32_t in_id, out_id, out_type;
	uint32_t out_dims[4];
	uint64_t size;
};

struct session {
	int active;
	uint32_t tw, th;
	uint32_t n_slots;
	Qnn_ContextHandle_t ctx;
	Qnn_GraphHandle_t graph;
	Qnn_Tensor_t tin_tpl, tout_tpl;
	Qnn_Tensor_t tin[NPUD_MAX_SLOTS];
	Qnn_Tensor_t tout[NPUD_MAX_SLOTS];
	uint32_t in_dims[4];
	uint32_t out_dims[4];
	char in_name[32];
	char out_name[32];
	int tensor_fd[NPUD_MAX_SLOTS];
	int head_fd[NPUD_MAX_SLOTS];
	void *tensor_map[NPUD_MAX_SLOTS];
	void *head_map[NPUD_MAX_SLOTS];
	size_t tensor_bytes, head_bytes;
	size_t alloc_tensor, alloc_head;
	Qnn_MemHandle_t tensor_mem[NPUD_MAX_SLOTS];
	Qnn_MemHandle_t head_mem[NPUD_MAX_SLOTS];
	int db_fd;
	struct npud_doorbell *db;
	pthread_t db_thread;
	int db_running;
	uint64_t frames;
};

/* npud.c: set from the command line and by signals. */
extern volatile sig_atomic_t g_stop;
extern char g_cache_dir[512];
extern const char *g_fsr4_weights, *g_fg_weights;

/* npud-qnn.c: the QNN backend, the power vote and the execution lock. */
extern pthread_mutex_t g_exec_mu;
extern QNN_INTERFACE_VER_TYPE g_q;
extern Qnn_BackendHandle_t g_be;
extern Qnn_DeviceHandle_t g_dev;
extern QnnHtpDevice_PerfInfrastructure_t g_perf;
extern int g_has_perf;
extern uint32_t g_power_id;
extern int g_burst_active;
extern double g_last_run;
extern void (*g_remote_register_buf)(void *buf, int size, int fd);

int init_qnn(const char *qnn_dir);
void set_burst(int enable);
int heap_alloc(size_t alloc_size, void **map_out);
int mem_register(Qnn_ContextHandle_t ctx, int fd, void *map, size_t alloc_size,
		 uint32_t *dims, Qnn_DataType_t dtype, Qnn_MemHandle_t *out_h);
Qnn_Tensor_t mk_io_tensor(uint32_t id, const char *nm, Qnn_TensorType_t type,
			  Qnn_DataType_t dt, uint32_t *dims);

/* npud-util.c */
double now_sec(void);
uint64_t now_ns(void);
uint64_t fnv1a64(const uint8_t *p, size_t n);
size_t align4096(size_t n);
int read_full(int fd, void *buf, size_t len);
int write_full(int fd, const void *buf, size_t len);
int send_rsp_fds(int fd, const struct npud_rsp *rsp, const int *fds, int nfds);
void ensure_dir(const char *path);

/* npud-session.c: the slots, the doorbell thread and teardown. */
void session_reset_fds(struct session *s);
void session_destroy(struct session *s);
int session_alloc_slots(struct session *s, Qnn_DataType_t in_dt, Qnn_DataType_t out_dt);
int session_start_doorbell(struct session *s, const char *memfd_name);

/* npud-fsr4.c */
int session_init(struct session *s, uint32_t tw, uint32_t th, uint32_t n_slots, int with_doorbell,
		 const uint8_t *weights, size_t weights_len, uint64_t *elapsed_ns);
int load_default_weights(uint8_t *buf, size_t want);

/* npud-fg.c */
int session_init_fg(struct session *s, uint32_t fw, uint32_t fh,
		    const uint8_t *weights, size_t weights_len, uint64_t *elapsed_ns);
uint8_t *load_default_fg_weights(size_t *out_len);

#endif /* NPUD_CORE_H */
