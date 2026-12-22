/* npud's FSR 4.1.1 INT8 sessions: build the graph (fsr4-graph.c), cache
 * the context binary in g_cache_dir, and map the slots. */
#define _GNU_SOURCE
#include "fsr4-graph.h"
#include "npud-core.h"

#include <errno.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "HTP/QnnHtpContext.h"
#include "HTP/QnnHtpGraph.h"

static void cache_path(char *out, size_t cap, uint64_t whash, uint32_t tw, uint32_t th)
{
	snprintf(out, cap, "%s/ctx_%016llx_%ux%u.bin", g_cache_dir,
		 (unsigned long long)whash, tw, th);
}

static int load_cached_graph(const char *path, uint64_t whash, uint32_t tw, uint32_t th,
			     struct session *s)
{
	FILE *f = fopen(path, "rb");
	if (!f)
		return 0;
	struct cache_head h;
	void *bin = NULL;
	int ok = fread(&h, sizeof(h), 1, f) == 1 &&
		 !memcmp(h.magic, "FSR4CTX8", 8) &&
		 h.weights_hash == whash && h.tw == tw && h.th == th &&
		 h.size > 0 && h.size < (64ULL << 20);
	if (ok) {
		bin = malloc(h.size);
		ok = bin && fread(bin, 1, h.size, f) == h.size;
	}
	fclose(f);
	if (ok) {
		ok = g_q.contextCreateFromBinary(g_be, g_dev, NULL, bin, h.size, &s->ctx, NULL) == QNN_SUCCESS &&
		     g_q.graphRetrieve(s->ctx, "fsr4", &s->graph) == QNN_SUCCESS;
	}
	free(bin);
	if (!ok) {
		if (s->ctx) {
			g_q.contextFree(s->ctx, NULL);
			s->ctx = NULL;
			s->graph = NULL;
		}
		return 0;
	}
	s->in_dims[0] = 1; s->in_dims[1] = th; s->in_dims[2] = tw; s->in_dims[3] = 16;
	memcpy(s->out_dims, h.out_dims, sizeof(s->out_dims));
	snprintf(s->out_name, sizeof(s->out_name), "t%u", h.out_id);
	s->tin_tpl = mk_io_tensor(h.in_id, "in", QNN_TENSOR_TYPE_APP_WRITE,
				  QNN_DATATYPE_SFIXED_POINT_8, s->in_dims);
	s->tout_tpl = mk_io_tensor(h.out_id, s->out_name, QNN_TENSOR_TYPE_APP_READ,
				   h.out_type, s->out_dims);
	return 1;
}

static void save_cached_graph(const char *path, uint64_t whash, uint32_t tw, uint32_t th,
			      const struct session *s)
{
	Qnn_ContextBinarySize_t size = 0, written = 0;
	if (g_q.contextGetBinarySize(s->ctx, &size) != QNN_SUCCESS || !size)
		return;
	void *bin = malloc(size);
	if (!bin)
		return;
	if (g_q.contextGetBinary(s->ctx, bin, size, &written) != QNN_SUCCESS) {
		free(bin);
		return;
	}
	ensure_dir(g_cache_dir);
	struct cache_head h;
	memset(&h, 0, sizeof(h));
	memcpy(h.magic, "FSR4CTX8", 8);
	h.weights_hash = whash;
	h.tw = tw;
	h.th = th;
	h.in_id = s->tin_tpl.v1.id;
	h.out_id = s->tout_tpl.v1.id;
	h.out_type = s->tout_tpl.v1.dataType;
	h.size = written;
	memcpy(h.out_dims, s->out_dims, sizeof(h.out_dims));
	char tmp[600];
	snprintf(tmp, sizeof(tmp), "%s.tmp.%d", path, getpid());
	FILE *f = fopen(tmp, "wb");
	int ok = f && fwrite(&h, sizeof(h), 1, f) == 1 && fwrite(bin, 1, written, f) == written;
	if (f && fclose(f))
		ok = 0;
	if (ok && rename(tmp, path) == 0) {
		fprintf(stderr, "npud: cached %ux%u graph in %s (%.1f MB)\n",
			tw, th, path, written / 1e6);
	} else {
		unlink(tmp);
	}
	free(bin);
}

/* Builds the FSR 4 graph for tw x th, caches its context binary at cpath and
 * loads it back into s. Returns 0, or a negative errno with s->ctx freed. */
static int fsr4_build_and_cache(struct session *s, const uint8_t *weights, size_t weights_len,
				uint32_t tw, uint32_t th, uint64_t whash, const char *cpath, uint64_t t0)
{
	Qnn_ErrorHandle_t e = g_q.contextCreate(g_be, g_dev, NULL, &s->ctx);
	if (e != QNN_SUCCESS) {
		fprintf(stderr, "npud: contextCreate failed: %lu\n", (unsigned long)e);
		return -EIO;
	}
	QnnHtpGraph_CustomConfig_t gc_opt = QNN_HTP_GRAPH_CUSTOM_CONFIG_INIT;
	gc_opt.option = QNN_HTP_GRAPH_CONFIG_OPTION_OPTIMIZATION;
	gc_opt.optimizationOption.type = QNN_HTP_GRAPH_OPTIMIZATION_TYPE_FINALIZE_OPTIMIZATION_FLAG;
	gc_opt.optimizationOption.floatValue = 3.0f;

	QnnHtpGraph_CustomConfig_t gc_vtcm = QNN_HTP_GRAPH_CUSTOM_CONFIG_INIT;
	gc_vtcm.option = QNN_HTP_GRAPH_CONFIG_OPTION_VTCM_SIZE_IN_MB;
	gc_vtcm.vtcmSizeInMB = 8;

	QnnHtpGraph_CustomConfig_t gc_hvx = QNN_HTP_GRAPH_CUSTOM_CONFIG_INIT;
	gc_hvx.option = QNN_HTP_GRAPH_CONFIG_OPTION_NUM_HVX_THREADS;
	gc_hvx.numHvxThreads = 8;

	QnnHtpGraph_CustomConfig_t gc_pack = QNN_HTP_GRAPH_CUSTOM_CONFIG_INIT;
	gc_pack.option = QNN_HTP_GRAPH_CONFIG_OPTION_WEIGHTS_PACKING;
	gc_pack.weightsPacking = true;

	QnnHtpGraph_CustomConfig_t gc_fuse = QNN_HTP_GRAPH_CUSTOM_CONFIG_INIT;
	gc_fuse.option = QNN_HTP_GRAPH_CONFIG_OPTION_ADVANCED_ACTIVATION_FUSION;
	gc_fuse.advancedActivationFusion = true;

	QnnGraph_Config_t gcfgs[5] = {
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_opt},
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_vtcm},
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_hvx},
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_pack},
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_fuse},
	};
	const QnnGraph_Config_t *gcfg_ptrs[] = {&gcfgs[0], &gcfgs[1], &gcfgs[2], &gcfgs[3], &gcfgs[4], NULL};
	e = g_q.graphCreate(s->ctx, "fsr4", gcfg_ptrs, &s->graph);
	if (e != QNN_SUCCESS) {
		fprintf(stderr, "npud: graphCreate with O3+8MB+HVX8+pack+fuse failed (%lu), retrying O3+8MB+HVX8+pack\n",
			(unsigned long)e);
		const QnnGraph_Config_t *gcfg_fb[] = {&gcfgs[0], &gcfgs[1], &gcfgs[2], &gcfgs[3], NULL};
		e = g_q.graphCreate(s->ctx, "fsr4", gcfg_fb, &s->graph);
	}
	if (e != QNN_SUCCESS) {
		fprintf(stderr, "npud: graphCreate failed: %lu\n", (unsigned long)e);
		g_q.contextFree(s->ctx, NULL);
		s->ctx = NULL;
		return -EIO;
	}
	struct fsr4_build_result br;
	int rc = fsr4_graph_build(&g_q, s->graph, weights, weights_len, tw, th, &br);
	if (rc < 0) {
		g_q.contextFree(s->ctx, NULL);
		s->ctx = NULL;
		return rc;
	}
	e = g_q.graphFinalize(s->graph, NULL, NULL);
	if (e != QNN_SUCCESS) {
		fprintf(stderr, "npud: graphFinalize(%ux%u) failed: %lu\n",
			tw, th, (unsigned long)e);
		fsr4_arena_free(br.arena);
		g_q.contextFree(s->ctx, NULL);
		s->ctx = NULL;
		return -EIO;
	}
	if (g_q.contextGetProperty) {
		QnnHtpContext_CustomProperty_t sp = QNN_HTP_CONTEXT_CUSTOM_PROPERTY_INIT;
		sp.option = QNN_HTP_CONTEXT_GET_PROP_MAX_SPILLFILL_BUFFER_SIZE;
		QnnContext_Property_t prop = {.option = QNN_CONTEXT_PROPERTY_OPTION_CUSTOM, .customProperty = &sp};
		QnnContext_Property_t *props[] = {&prop, NULL};
		if (g_q.contextGetProperty(s->ctx, props) == QNN_SUCCESS) {
			fprintf(stderr, "npud: spill/fill buffer = %.2f MB\n",
				(double)sp.spillfillBufferSize / (1024.0 * 1024.0));
		}
	}
	s->in_dims[0] = 1; s->in_dims[1] = th; s->in_dims[2] = tw; s->in_dims[3] = 16;
	memcpy(s->out_dims, br.tout.v1.dimensions, sizeof(s->out_dims));
	snprintf(s->out_name, sizeof(s->out_name), "t%u", br.tout.v1.id);
	s->tin_tpl = mk_io_tensor(br.tin.v1.id, "in", QNN_TENSOR_TYPE_APP_WRITE,
				  QNN_DATATYPE_SFIXED_POINT_8, s->in_dims);
	s->tout_tpl = mk_io_tensor(br.tout.v1.id, s->out_name, QNN_TENSOR_TYPE_APP_READ,
				   br.tout.v1.dataType, s->out_dims);
	fsr4_arena_free(br.arena);
	fprintf(stderr, "npud: finalized %ux%u (%u convs) in %.0f ms\n",
		tw, th, br.conv_count, (now_ns() - t0) / 1e6);
	save_cached_graph(cpath, whash, tw, th, s);
	/* Reload serialized binary immediately so even the first launch at a new
	 * resolution runs with pure runtime context (no prepare-context slowdown). */
	g_q.contextFree(s->ctx, NULL);
	s->ctx = NULL;
	s->graph = NULL;
	if (!load_cached_graph(cpath, whash, tw, th, s)) {
		fprintf(stderr, "npud: failed to reload freshly cached %s\n", cpath);
		return -EIO;
	}
	return 0;
}

int load_default_weights(uint8_t *buf, size_t want)
{
	const char *candidates[] = {
		g_fsr4_weights,
		"/var/lib/npud/weights.bin",
		"/usr/share/npud/weights.bin",
		NULL,
	};
	for (int i = 0; i < 3; i++) {
		if (!candidates[i] || !candidates[i][0])
			continue;
		FILE *f = fopen(candidates[i], "rb");
		if (!f)
			continue;
		size_t n = fread(buf, 1, want, f);
		fclose(f);
		if (n == want) {
			fprintf(stderr, "npud: loaded default weights from %s\n", candidates[i]);
			return 0;
		}
	}
	return -ENOENT;
}

int session_init(struct session *s, uint32_t tw, uint32_t th, uint32_t n_slots, int with_doorbell,
		 const uint8_t *weights, size_t weights_len, uint64_t *elapsed_ns)
{
	session_destroy(s);
	session_reset_fds(s);

	if (tw < 16 || th < 16 || (tw % 4) != 0 || (th % 4) != 0 || tw > 2048 || th > 2048)
		return -EINVAL;
	if (n_slots < 1 || n_slots > NPUD_MAX_SLOTS)
		return -EINVAL;

	uint64_t t0 = now_ns();
	uint64_t whash = fnv1a64(weights, weights_len);
	char cpath[560];
	cache_path(cpath, sizeof(cpath), whash, tw, th);

	if (load_cached_graph(cpath, whash, tw, th, s)) {
		fprintf(stderr, "npud: loaded cached %ux%u graph in %.1f ms\n",
			tw, th, (now_ns() - t0) / 1e6);
	} else {
		int rc = fsr4_build_and_cache(s, weights, weights_len, tw, th, whash, cpath, t0);
		if (rc < 0)
			return rc;
	}

	s->tw = tw;
	s->th = th;
	s->n_slots = n_slots;
	s->tensor_bytes = (size_t)tw * th * 16;
	s->head_bytes = (size_t)tw * th * 32;
	s->alloc_tensor = align4096(s->tensor_bytes);
	s->alloc_head = align4096(s->head_bytes);
	s->active = 1;

	int rc = session_alloc_slots(s, QNN_DATATYPE_SFIXED_POINT_8, QNN_DATATYPE_SFIXED_POINT_8);
	if (rc < 0)
		return rc;

	if (with_doorbell) {
		rc = session_start_doorbell(s, "npud-db");
		if (rc < 0)
			return rc;
	}

	/* Force fresh burst power vote on next inference after context create/finalize. */
	pthread_mutex_lock(&g_exec_mu);
	g_burst_active = 0;
	pthread_mutex_unlock(&g_exec_mu);

	*elapsed_ns = now_ns() - t0;
	return 0;
}
