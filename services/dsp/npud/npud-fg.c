/* npud's RIFE v4.22-lite frame-generation sessions: build the graph
 * (fg-graph.c), cache the context binary in g_cache_dir, and map the slot. */
#define _GNU_SOURCE
#include "fg-graph.h"
#include "npud-core.h"

#include <errno.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "HTP/QnnHtpGraph.h"

uint8_t *load_default_fg_weights(size_t *out_len)
{
	const char *candidates[] = {
		g_fg_weights,
		"/var/lib/npud/fg_rife422_qnn.bin",
		"/usr/share/npud/fg_rife422_qnn.bin",
		NULL,
	};
	for (int i = 0; candidates[i] || i == 0; i++) {
		if (i > 0 && !candidates[i])
			break;
		if (!candidates[i] || !candidates[i][0])
			continue;
		FILE *f = fopen(candidates[i], "rb");
		if (!f)
			continue;
		fseek(f, 0, SEEK_END);
		long sz = ftell(f);
		fseek(f, 0, SEEK_SET);
		if (sz <= 20 || sz > (64L << 20)) {
			fclose(f);
			continue;
		}
		uint8_t *buf = malloc((size_t)sz);
		if (!buf) {
			fclose(f);
			return NULL;
		}
		if (fread(buf, 1, (size_t)sz, f) == (size_t)sz) {
			fclose(f);
			fprintf(stderr, "npud: loaded FG weights from %s (%.2f MB)\n",
				candidates[i], sz / 1048576.0);
			*out_len = (size_t)sz;
			return buf;
		}
		free(buf);
		fclose(f);
	}
	return NULL;
}

static void fg_cache_path(char *out, size_t cap, uint64_t whash, uint32_t fw, uint32_t fh)
{
	snprintf(out, cap, "%s/fg_%016llx_%ux%u.bin", g_cache_dir,
		 (unsigned long long)whash, fw, fh);
}

static int load_cached_fg_graph(const char *path, uint64_t whash, uint32_t fw, uint32_t fh,
				struct session *s)
{
	FILE *f = fopen(path, "rb");
	if (!f)
		return 0;
	struct cache_head h;
	void *bin = NULL;
	int ok = fread(&h, sizeof(h), 1, f) == 1 &&
		 !memcmp(h.magic, "FG422C1\0", 8) &&
		 h.weights_hash == whash && h.tw == fw && h.th == fh &&
		 h.size > 0 && h.size < (64ULL << 20);
	if (ok) {
		bin = malloc(h.size);
		ok = bin && fread(bin, 1, h.size, f) == h.size;
	}
	fclose(f);
	if (ok) {
		ok = g_q.contextCreateFromBinary(g_be, g_dev, NULL, bin, h.size, &s->ctx, NULL) == QNN_SUCCESS &&
		     g_q.graphRetrieve(s->ctx, "rife422", &s->graph) == QNN_SUCCESS;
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
	s->in_dims[0] = 1; s->in_dims[1] = fh; s->in_dims[2] = fw; s->in_dims[3] = 6;
	memcpy(s->out_dims, h.out_dims, sizeof(s->out_dims));
	snprintf(s->in_name, sizeof(s->in_name), "fgt0");
	snprintf(s->out_name, sizeof(s->out_name), "fgt%u", h.out_id);
	s->tin_tpl = mk_io_tensor(h.in_id, s->in_name, QNN_TENSOR_TYPE_APP_WRITE,
				  QNN_DATATYPE_UFIXED_POINT_8, s->in_dims);
	s->tin_tpl.v1.quantizeParams.scaleOffsetEncoding.scale = 1.0f / 255.0f;
	s->tin_tpl.v1.quantizeParams.scaleOffsetEncoding.offset = 0;
	s->tout_tpl = mk_io_tensor(h.out_id, s->out_name, QNN_TENSOR_TYPE_APP_READ,
				   QNN_DATATYPE_UFIXED_POINT_16, s->out_dims);
	s->tout_tpl.v1.quantizeParams.scaleOffsetEncoding.scale = FG_OUT_SCALE;
	s->tout_tpl.v1.quantizeParams.scaleOffsetEncoding.offset = FG_OUT_OFFSET;
	return 1;
}

static void save_cached_fg_graph(const char *path, uint64_t whash, uint32_t fw, uint32_t fh,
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
	memcpy(h.magic, "FG422C1\0", 8);
	h.weights_hash = whash;
	h.tw = fw;
	h.th = fh;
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
		fprintf(stderr, "npud: cached FG %ux%u graph in %s (%.1f MB)\n",
			fw, fh, path, written / 1e6);
	} else {
		unlink(tmp);
	}
	free(bin);
}

/* Builds the RIFE graph for fw x fh, caches its context binary at cpath and
 * loads it back into s. Returns 0, or a negative errno with s->ctx freed. */
static int fg_build_and_cache(struct session *s, const uint8_t *weights, size_t weights_len,
			      uint32_t fw, uint32_t fh, uint64_t whash, const char *cpath, uint64_t t0)
{
	Qnn_ErrorHandle_t e = g_q.contextCreate(g_be, g_dev, NULL, &s->ctx);
	if (e != QNN_SUCCESS)
		return -EIO;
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

	QnnGraph_Config_t gcfgs[4] = {
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_opt},
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_vtcm},
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_hvx},
		{.option = QNN_GRAPH_CONFIG_OPTION_CUSTOM, .customConfig = &gc_pack},
	};
	const QnnGraph_Config_t *gcfg_ptrs[] = {&gcfgs[0], &gcfgs[1], &gcfgs[2], &gcfgs[3], NULL};
	e = g_q.graphCreate(s->ctx, "rife422", gcfg_ptrs, &s->graph);
	if (e != QNN_SUCCESS) {
		g_q.contextFree(s->ctx, NULL);
		s->ctx = NULL;
		return -EIO;
	}
	struct fg_build_result br;
	int rc = fg_graph_build(&g_q, s->graph, weights, weights_len, fw, fh, &br);
	if (rc < 0) {
		g_q.contextFree(s->ctx, NULL);
		s->ctx = NULL;
		return rc;
	}
	e = g_q.graphFinalize(s->graph, NULL, NULL);
	if (e != QNN_SUCCESS) {
		fprintf(stderr, "npud: FG graphFinalize(%ux%u) failed: %lu\n",
			fw, fh, (unsigned long)e);
		fg_arena_free(br.arena);
		g_q.contextFree(s->ctx, NULL);
		s->ctx = NULL;
		return -EIO;
	}
	s->in_dims[0] = 1; s->in_dims[1] = fh; s->in_dims[2] = fw; s->in_dims[3] = 6;
	s->out_dims[0] = 1; s->out_dims[1] = fh; s->out_dims[2] = fw; s->out_dims[3] = 5;
	snprintf(s->in_name, sizeof(s->in_name), "%s", br.tin.v1.name);
	snprintf(s->out_name, sizeof(s->out_name), "%s", br.tout.v1.name);
	s->tin_tpl = mk_io_tensor(br.tin.v1.id, s->in_name, QNN_TENSOR_TYPE_APP_WRITE,
				  QNN_DATATYPE_UFIXED_POINT_8, s->in_dims);
	s->tin_tpl.v1.quantizeParams.scaleOffsetEncoding.scale = 1.0f / 255.0f;
	s->tin_tpl.v1.quantizeParams.scaleOffsetEncoding.offset = 0;
	s->tout_tpl = mk_io_tensor(br.tout.v1.id, s->out_name, QNN_TENSOR_TYPE_APP_READ,
				   QNN_DATATYPE_UFIXED_POINT_16, s->out_dims);
	s->tout_tpl.v1.quantizeParams.scaleOffsetEncoding.scale = FG_OUT_SCALE;
	s->tout_tpl.v1.quantizeParams.scaleOffsetEncoding.offset = FG_OUT_OFFSET;
	fg_arena_free(br.arena);
	fprintf(stderr, "npud: finalized FG %ux%u (%u convs) in %.0f ms\n",
		fw, fh, br.conv_count, (now_ns() - t0) / 1e6);
	save_cached_fg_graph(cpath, whash, fw, fh, s);
	g_q.contextFree(s->ctx, NULL);
	s->ctx = NULL;
	s->graph = NULL;
	if (!load_cached_fg_graph(cpath, whash, fw, fh, s)) {
		fprintf(stderr, "npud: failed to reload freshly cached FG %s\n", cpath);
		return -EIO;
	}
	return 0;
}

int session_init_fg(struct session *s, uint32_t fw, uint32_t fh,
		    const uint8_t *weights, size_t weights_len, uint64_t *elapsed_ns)
{
	session_destroy(s);
	session_reset_fds(s);

	if (fw < 64 || fh < 64 || (fw % 32u) != 0 || (fh % 32u) != 0 || fw > 1024 || fh > 1024)
		return -EINVAL;

	uint64_t t0 = now_ns();
	uint64_t whash = fnv1a64(weights, weights_len);
	char cpath[560];
	fg_cache_path(cpath, sizeof(cpath), whash, fw, fh);

	if (load_cached_fg_graph(cpath, whash, fw, fh, s)) {
		fprintf(stderr, "npud: loaded cached FG %ux%u graph in %.1f ms\n",
			fw, fh, (now_ns() - t0) / 1e6);
	} else {
		int rc = fg_build_and_cache(s, weights, weights_len, fw, fh, whash, cpath, t0);
		if (rc < 0)
			return rc;
	}

	s->tw = fw;
	s->th = fh;
	s->n_slots = 1;
	s->tensor_bytes = (size_t)fw * fh * 6u;
	s->head_bytes = (size_t)fw * fh * 5u * 2u;
	s->alloc_tensor = align4096(s->tensor_bytes);
	s->alloc_head = align4096(s->head_bytes);
	s->active = 1;

	int rc = session_alloc_slots(s, QNN_DATATYPE_UFIXED_POINT_8, QNN_DATATYPE_UFIXED_POINT_16);
	if (rc < 0)
		return rc;
	rc = session_start_doorbell(s, "fsr4-fg-db");
	if (rc < 0)
		return rc;

	pthread_mutex_lock(&g_exec_mu);
	g_burst_active = 0;
	pthread_mutex_unlock(&g_exec_mu);

	*elapsed_ns = now_ns() - t0;
	return 0;
}
