/* npud's prebuilt context binaries (protocol version 3): load a QNN
 * context binary from an allowed model directory, share one dma-buf per
 * graph input and output with the client, run the graph on request, and
 * unload. QnnSystem describes the graph's tensors; the client finds them by
 * name in the CTX_LOAD reply. */
#define _GNU_SOURCE
#include "npud-ctx.h"
#include "npud-core.h"
#include "npud-ctx-path.h"

#include <dlfcn.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#include "System/QnnSystemInterface.h"

struct ctx_tensor {
	char name[NPUD_CTX_NAME_LEN];
	uint32_t dims[NPUD_CTX_MAX_RANK];
	int fd;
	void *map;
	Qnn_MemHandle_t mem;
	struct npud_ctx_tensor wire;
};

struct ctx_session {
	uint32_t handle;
	Qnn_ContextHandle_t ctx;
	Qnn_GraphHandle_t graph;
	char graph_name[256]; /* the wire carries the first 63 bytes */
	char label[64];
	uint32_t n_in, n_out;
	struct ctx_tensor tn[NPUD_CTX_MAX_TENSORS]; /* inputs, then outputs */
	Qnn_Tensor_t qin[NPUD_CTX_MAX_TENSORS];
	Qnn_Tensor_t qout[NPUD_CTX_MAX_TENSORS];
	uint64_t runs;
};

static QNN_SYSTEM_INTERFACE_VER_TYPE g_sys;
static int g_has_sys;
static struct npud_model_dirs g_dirs;
static unsigned g_loaded;
static uint32_t g_next_handle = 1;

void ctx_init(const char *qnn_dir)
{
	void *so = NULL;
	if (qnn_dir && qnn_dir[0]) {
		char p[512];
		snprintf(p, sizeof(p), "%s/libQnnSystem.so", qnn_dir);
		so = dlopen(p, RTLD_NOW | RTLD_LOCAL);
	}
	if (!so)
		so = dlopen("libQnnSystem.so", RTLD_NOW | RTLD_LOCAL);
	typedef Qnn_ErrorHandle_t (*ProvFn)(const QnnSystemInterface_t ***, uint32_t *);
	ProvFn get = so ? (ProvFn)dlsym(so, "QnnSystemInterface_getProviders") : NULL;
	const QnnSystemInterface_t **prov = NULL;
	uint32_t n = 0;
	if (!get || get(&prov, &n) != QNN_SUCCESS || !n) {
		fprintf(stderr, "npud: libQnnSystem.so unavailable (%s); context binaries off\n",
			so ? "no providers" : dlerror());
		return;
	}
	g_sys = prov[0]->QNN_SYSTEM_INTERFACE_VER_NAME;
	g_has_sys = g_sys.systemContextCreate && g_sys.systemContextGetBinaryInfo &&
		    g_sys.systemContextFree;
	if (!g_dirs.n)
		npud_model_dirs_add(&g_dirs, "/var/lib/npud/models");
}

int ctx_add_model_dir(const char *dir)
{
	return npud_model_dirs_add(&g_dirs, dir);
}

void ctx_model_dirs_str(char *out, size_t cap)
{
	size_t used = 0;
	out[0] = '\0';
	for (unsigned i = 0; i < g_dirs.n && used < cap; i++)
		used += (size_t)snprintf(out + used, cap - used, "%s%s", i ? ", " : "", g_dirs.dir[i]);
}

static void session_free(struct ctx_session *s)
{
	uint32_t n = s->n_in + s->n_out;
	for (uint32_t i = 0; i < n; i++) {
		if (s->tn[i].mem && g_q.memDeRegister)
			g_q.memDeRegister(&s->tn[i].mem, 1);
	}
	if (s->ctx)
		g_q.contextFree(s->ctx, NULL);
	for (uint32_t i = 0; i < n; i++) {
		struct ctx_tensor *t = &s->tn[i];
		if (t->map) {
			g_remote_register_buf(t->map, (int)t->wire.alloc, -1);
			munmap(t->map, t->wire.alloc);
		}
		if (t->fd >= 0)
			close(t->fd);
	}
	free(s);
}

/* Logs why a context binary is refused; returns -EINVAL. */
static int refuse(const char *why, const char *what)
{
	fprintf(stderr, "npud: context binary refused: %s%s%s\n", why, what ? " " : "", what ? what : "");
	return -EINVAL;
}

/* Copies one graph tensor's description from QnnSystem into slot t and the
 * execute template q. Returns 0 or -EINVAL. */
static int copy_tensor(const Qnn_Tensor_t *src, struct ctx_tensor *t, Qnn_Tensor_t *q)
{
	if (src->version != QNN_TENSOR_VERSION_1 && src->version != QNN_TENSOR_VERSION_2)
		return refuse("unknown tensor version", NULL);
	/* Version 2 starts with version 1's fields. */
	const Qnn_TensorV1_t *v = &src->v1;
	if (!v->name || strlen(v->name) >= sizeof(t->name))
		return refuse("tensor name missing or longer than 63 bytes:", v->name);
	if (v->rank > NPUD_CTX_MAX_RANK || !v->dimensions)
		return refuse("tensor rank over 8 or no shape:", v->name);
	struct npud_ctx_tensor *w = &t->wire;
	memset(w, 0, sizeof(*w));
	snprintf(t->name, sizeof(t->name), "%s", v->name);
	memcpy(w->name, t->name, sizeof(w->name));
	memcpy(t->dims, v->dimensions, v->rank * sizeof(uint32_t));
	memcpy(w->dims, t->dims, sizeof(w->dims));
	w->dtype = (uint32_t)v->dataType;
	w->rank = v->rank;
	if (npud_tensor_bytes(w->dtype, t->dims, w->rank, &w->bytes) < 0)
		return refuse("tensor type or shape npud cannot share:", v->name);
	w->alloc = align4096(w->bytes);

	const Qnn_QuantizeParams_t *qp = &v->quantizeParams;
	if (qp->encodingDefinition != QNN_DEFINITION_DEFINED) {
		w->quant = NPUD_CTX_QUANT_NONE;
	} else if (qp->quantizationEncoding == QNN_QUANTIZATION_ENCODING_SCALE_OFFSET) {
		w->quant = NPUD_CTX_QUANT_SCALE_OFFSET;
		w->scale = qp->scaleOffsetEncoding.scale;
		w->offset = qp->scaleOffsetEncoding.offset;
	} else if (qp->quantizationEncoding == QNN_QUANTIZATION_ENCODING_BW_SCALE_OFFSET) {
		w->quant = NPUD_CTX_QUANT_SCALE_OFFSET;
		w->scale = qp->bwScaleOffsetEncoding.scale;
		w->offset = qp->bwScaleOffsetEncoding.offset;
	} else {
		return refuse("quantisation encoding not per-tensor:", v->name);
	}

	*q = *src;
	q->v1.name = t->name;
	q->v1.dimensions = t->dims;
	if (q->version == QNN_TENSOR_VERSION_2) {
		q->v2.isDynamicDimensions = NULL;
		q->v2.isProduced = 0;
	}
	return 0;
}

/* Reads the graph's tensors from the context binary at bin. */
static int describe(struct ctx_session *s, const void *bin, uint64_t size)
{
	QnnSystemContext_Handle_t sys = NULL;
	if (g_sys.systemContextCreate(&sys) != QNN_SUCCESS)
		return -EIO;
	const QnnSystemContext_BinaryInfo_t *bi = NULL;
	Qnn_ContextBinarySize_t bisz = 0;
	int rc = -EINVAL;
	if (g_sys.systemContextGetBinaryInfo(sys, (void *)bin, size, &bi, &bisz) != QNN_SUCCESS || !bi) {
		refuse("not a QNN context binary", NULL);
		goto out;
	}
	uint32_t ng = 0;
	const QnnSystemContext_GraphInfo_t *g = NULL;
	if (bi->version == QNN_SYSTEM_CONTEXT_BINARY_INFO_VERSION_1) {
		ng = bi->contextBinaryInfoV1.numGraphs; g = bi->contextBinaryInfoV1.graphs;
	} else if (bi->version == QNN_SYSTEM_CONTEXT_BINARY_INFO_VERSION_2) {
		ng = bi->contextBinaryInfoV2.numGraphs; g = bi->contextBinaryInfoV2.graphs;
	} else if (bi->version == QNN_SYSTEM_CONTEXT_BINARY_INFO_VERSION_3) {
		ng = bi->contextBinaryInfoV3.numGraphs; g = bi->contextBinaryInfoV3.graphs;
	}
	if (ng != 1 || !g) {
		refuse("not exactly one graph", NULL);
		goto out;
	}
	/* Graph info versions 2 and 3 start with version 1's fields. */
	if (g->version < QNN_SYSTEM_CONTEXT_GRAPH_INFO_VERSION_1 ||
	    g->version > QNN_SYSTEM_CONTEXT_GRAPH_INFO_VERSION_3) {
		refuse("unknown graph info version", NULL);
		goto out;
	}
	const QnnSystemContext_GraphInfoV1_t *gi = &g->graphInfoV1;
	if (!gi->graphName || strlen(gi->graphName) >= sizeof(s->graph_name) || !gi->numGraphInputs ||
	    !gi->numGraphOutputs || gi->numGraphInputs + gi->numGraphOutputs > NPUD_CTX_MAX_TENSORS) {
		refuse("graph name over 255 bytes, or no inputs or outputs, or over 16 tensors", NULL);
		goto out;
	}
	snprintf(s->graph_name, sizeof(s->graph_name), "%s", gi->graphName);
	s->n_in = gi->numGraphInputs;
	s->n_out = gi->numGraphOutputs;
	for (uint32_t i = 0; i < s->n_in; i++) {
		if (copy_tensor(&gi->graphInputs[i], &s->tn[i], &s->qin[i]) < 0)
			goto out;
	}
	for (uint32_t i = 0; i < s->n_out; i++) {
		if (copy_tensor(&gi->graphOutputs[i], &s->tn[s->n_in + i], &s->qout[i]) < 0)
			goto out;
	}
	rc = 0;
out:
	g_sys.systemContextFree(sys);
	return rc;
}

/* Allocates, maps and registers one dma-buf per tensor and binds it to the
 * execute templates. */
static int bind_buffers(struct ctx_session *s)
{
	for (uint32_t i = 0; i < s->n_in + s->n_out; i++) {
		struct ctx_tensor *t = &s->tn[i];
		t->fd = heap_alloc(t->wire.alloc, &t->map);
		if (t->fd < 0) {
			int e = t->fd;
			t->fd = -1;
			t->map = NULL;
			return e;
		}
		int rc = mem_register_shape(s->ctx, t->fd, t->map, t->wire.alloc, t->wire.rank, t->dims,
					    (Qnn_DataType_t)t->wire.dtype, &t->mem);
		if (rc < 0)
			return rc;
		Qnn_Tensor_t *q = i < s->n_in ? &s->qin[i] : &s->qout[i - s->n_in];
		q->v1.memType = QNN_TENSORMEMTYPE_MEMHANDLE;
		q->v1.memHandle = t->mem;
	}
	return 0;
}

/* Loads the context binary in model_fd into a new session. */
static int session_load(int model_fd, uint64_t size, struct ctx_session **out)
{
	struct ctx_session *s = calloc(1, sizeof(*s));
	if (!s)
		return -ENOMEM;
	for (uint32_t i = 0; i < NPUD_CTX_MAX_TENSORS; i++)
		s->tn[i].fd = -1;
	void *bin = mmap(NULL, size, PROT_READ, MAP_PRIVATE, model_fd, 0);
	if (bin == MAP_FAILED) {
		free(s);
		return -errno;
	}
	int rc = describe(s, bin, size);
	if (rc == 0) {
		Qnn_ErrorHandle_t e = g_q.contextCreateFromBinary(g_be, g_dev, NULL, bin, size, &s->ctx, NULL);
		if (e != QNN_SUCCESS) {
			fprintf(stderr, "npud: contextCreateFromBinary failed: %lu\n", (unsigned long)e);
			s->ctx = NULL;
			rc = -EIO;
		} else if (g_q.graphRetrieve(s->ctx, s->graph_name, &s->graph) != QNN_SUCCESS) {
			rc = -EIO;
		}
	}
	munmap(bin, size);
	if (rc == 0)
		rc = bind_buffers(s);
	if (rc < 0) {
		session_free(s);
		return rc;
	}
	*out = s;
	return 0;
}

static int reply(int cfd, int32_t status, uint64_t time_ns)
{
	struct npud_rsp rsp;
	memset(&rsp, 0, sizeof(rsp));
	rsp.version = NPUD_PROTO_VERSION;
	rsp.status = status;
	rsp.time_ns = time_ns;
	return send_rsp_fds(cfd, &rsp, NULL, 0);
}

/* Sends the CTX_LOAD success reply with one fd per tensor. */
static int reply_loaded(int cfd, const struct ctx_session *s, uint64_t time_ns)
{
	uint32_t n = s->n_in + s->n_out;
	size_t len = sizeof(struct npud_rsp) + sizeof(struct npud_ctx_info) + n * sizeof(struct npud_ctx_tensor);
	uint8_t buf[sizeof(struct npud_rsp) + sizeof(struct npud_ctx_info) +
		    NPUD_CTX_MAX_TENSORS * sizeof(struct npud_ctx_tensor)];
	struct npud_rsp rsp;
	memset(&rsp, 0, sizeof(rsp));
	rsp.version = NPUD_PROTO_VERSION;
	rsp.time_ns = time_ns;
	struct npud_ctx_info info;
	memset(&info, 0, sizeof(info));
	info.handle = s->handle;
	info.n_inputs = s->n_in;
	info.n_outputs = s->n_out;
	snprintf(info.graph, sizeof(info.graph), "%.63s", s->graph_name);
	int fds[NPUD_CTX_MAX_TENSORS];
	uint8_t *p = buf + sizeof(rsp) + sizeof(info);
	for (uint32_t i = 0; i < n; i++) {
		const struct npud_ctx_tensor *w = &s->tn[i].wire;
		if (i < s->n_in) {
			rsp.tensor_bytes += w->bytes;
			rsp.alloc_tensor += w->alloc;
		} else {
			rsp.head_bytes += w->bytes;
			rsp.alloc_head += w->alloc;
		}
		memcpy(p + i * sizeof(*w), w, sizeof(*w));
		fds[i] = s->tn[i].fd;
	}
	memcpy(buf, &rsp, sizeof(rsp));
	memcpy(buf + sizeof(rsp), &info, sizeof(info));
	return send_msg_fds(cfd, buf, len, fds, (int)n);
}

static int free_slot(const struct ctx_set *set)
{
	for (unsigned i = 0; i < NPUD_CTX_MAX_PER_CLIENT; i++) {
		if (!set->s[i])
			return (int)i;
	}
	return -1;
}

int ctx_handle_load(int cfd, struct ctx_set *set, const struct npud_req *req,
		    int passed_fd, int rt_busy)
{
	/* A length npud cannot read leaves the stream out of step: answer and
	 * close the connection. */
	if (req->flags < sizeof(struct npud_ctx_load) || req->flags > NPUD_CTX_MAX_PAYLOAD) {
		reply(cfd, -EINVAL, 0);
		return -EINVAL;
	}
	uint8_t payload[NPUD_CTX_MAX_PAYLOAD];
	int rc = read_full(cfd, payload, req->flags);
	if (rc < 0)
		return rc;
	struct npud_ctx_ref ref;
	rc = npud_ctx_parse_load(payload, req->flags, &ref);
	if (rc < 0)
		return reply(cfd, rc, 0);
	if (rt_busy)
		return reply(cfd, -EBUSY, 0);
	int slot = free_slot(set);
	if (slot < 0 || g_loaded >= NPUD_CTX_MAX_LOADED)
		return reply(cfd, -ENOSPC, 0);
	if (!g_has_sys)
		return reply(cfd, -EIO, 0);

	uint64_t t0 = now_ns(), size = 0;
	int mfd = npud_ctx_open_model(&g_dirs, &ref, passed_fd, &size);
	if (mfd < 0) {
		fprintf(stderr, "npud: CTX_LOAD %s: %s\n", ref.path[0] ? ref.path : "(fd)", strerror(-mfd));
		return reply(cfd, mfd, 0);
	}
	struct ctx_session *s = NULL;
	rc = session_load(mfd, size, &s);
	close(mfd);
	if (rc < 0) {
		fprintf(stderr, "npud: CTX_LOAD %s failed: %s\n", ref.path[0] ? ref.path : "(fd)", strerror(-rc));
		return reply(cfd, rc, 0);
	}
	s->handle = g_next_handle++;
	if (!g_next_handle)
		g_next_handle = 1;
	snprintf(s->label, sizeof(s->label), "%.63s", ref.path[0] ? ref.path : "(fd)");
	set->s[slot] = s;
	g_loaded++;
	/* Fresh burst vote on the next run, as after any context create. */
	pthread_mutex_lock(&g_exec_mu);
	g_burst_active = 0;
	pthread_mutex_unlock(&g_exec_mu);
	uint64_t dt = now_ns() - t0;
	fprintf(stderr, "npud: loaded context %s (graph %s, %u in, %u out) as %u in %.1f ms\n",
		s->label, s->graph_name, s->n_in, s->n_out, s->handle, dt / 1e6);
	return reply_loaded(cfd, s, dt);
}

static int find(const struct ctx_set *set, uint32_t handle)
{
	for (unsigned i = 0; i < NPUD_CTX_MAX_PER_CLIENT; i++) {
		if (set->s[i] && set->s[i]->handle == handle)
			return (int)i;
	}
	return -1;
}

int ctx_handle_run(int cfd, struct ctx_set *set, const struct npud_req *req, int rt_busy)
{
	int i = find(set, req->flags);
	if (i < 0)
		return reply(cfd, -EBADF, 0);
	if (rt_busy)
		return reply(cfd, -EBUSY, 0);
	struct ctx_session *s = set->s[i];
	pthread_mutex_lock(&g_exec_mu);
	set_burst(1);
	uint64_t t0 = now_ns();
	Qnn_ErrorHandle_t e = g_q.graphExecute(s->graph, s->qin, s->n_in, s->qout, s->n_out, NULL, NULL);
	uint64_t dt = now_ns() - t0;
	g_last_run = now_sec();
	pthread_mutex_unlock(&g_exec_mu);
	if (e != QNN_SUCCESS) {
		fprintf(stderr, "npud: CTX_RUN %s: graphExecute failed: %lu\n", s->label, (unsigned long)e);
		return reply(cfd, -EIO, dt);
	}
	s->runs++;
	return reply(cfd, 0, dt);
}

static void unload_slot(struct ctx_set *set, int i)
{
	struct ctx_session *s = set->s[i];
	fprintf(stderr, "npud: unloaded context %s (%u, %llu runs)\n",
		s->label, s->handle, (unsigned long long)s->runs);
	session_free(s);
	set->s[i] = NULL;
	g_loaded--;
}

int ctx_handle_unload(int cfd, struct ctx_set *set, const struct npud_req *req)
{
	int i = find(set, req->flags);
	if (i < 0)
		return reply(cfd, -EBADF, 0);
	unload_slot(set, i);
	return reply(cfd, 0, 0);
}

void ctx_unload_all(struct ctx_set *set)
{
	for (int i = 0; i < (int)NPUD_CTX_MAX_PER_CLIENT; i++) {
		if (set->s[i])
			unload_slot(set, i);
	}
}
