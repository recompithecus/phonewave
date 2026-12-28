/* Shared wire protocol between npud (Phonewave) and clients
 * (denial-ffx Vulkan layer, test tools, future NPU services).
 *
 * Transport: AF_UNIX SOCK_STREAM. npud listens on the abstract socket
 * "\0denial-npud" and on the filesystem socket /run/npud/socket (mode 0660,
 * group fastrpc), for clients in sandboxes that block abstract sockets.
 * Both sockets serve the same protocol.
 * All fields are little-endian fixed-width integers (same ABI for
 * aarch64 and x86_64 clients).
 */
#ifndef NPUD_PROTO_H
#define NPUD_PROTO_H

#include <stdint.h>

#define NPUD_SOCK_NAME         "denial-npud"
#define NPUD_SOCK_PATH         "/run/npud/socket"
#define NPUD_PROTO_VERSION     3u /* 3: CTX_LOAD, CTX_RUN, CTX_UNLOAD */
#define NPUD_FSR4_WEIGHTS_SIZE 131072u /* 128 KB FSR4UPSCALER_InitializerBuffer */
#define NPUD_MAX_SLOTS         8u

enum npud_op {
	NPUD_OP_PING            = 1, /* probe daemon liveness */
	NPUD_OP_INIT_FSR4       = 2, /* create 1-slot FSR 4 session (legacy socket RUN) */
	NPUD_OP_RUN             = 3, /* execute graph on slot 0 over socket */
	NPUD_OP_INIT_FSR4_STRIP = 4, /* create N-slot FSR 4 strip session + shared-memory doorbell */
	NPUD_OP_INIT_FG         = 5, /* create 1-slot RIFE v4.22-lite framegen session + doorbell */
	/* Version 3: prebuilt QNN context binaries (see "Context binaries" below). */
	NPUD_OP_CTX_LOAD        = 6, /* load a context binary from an allowed model directory */
	NPUD_OP_CTX_RUN         = 7, /* execute a loaded context's graph once */
	NPUD_OP_CTX_UNLOAD      = 8, /* free a loaded context */
};

struct npud_req {
	uint32_t op;
	uint32_t flags; /* INIT_FSR4[_STRIP]: low 24 bits = weights len (0 or 131072), high 8 bits = n_slots */
	uint32_t tw;    /* tensor width */
	uint32_t th;    /* tensor height per strip */
};

/* Response header.
 * - INIT_FSR4: 2 FDs via SCM_RIGHTS: [0]=tensor_fd, [1]=head_fd.
 * - INIT_FSR4_STRIP (n_slots = N): 2*N+1 FDs via SCM_RIGHTS:
 *     [0..N-1]   = tensor_fd[0..N-1] (int8)
 *     [N..2*N-1] = head_fd[0..N-1]   (int8)
 *     [2*N]      = doorbell_fd       (4096-byte shared memfd)
 * - INIT_FG: 3 FDs via SCM_RIGHTS: [0]=in_fd (uint8x6), [1]=out_fd (uint16x5), [2]=doorbell_fd.
 */
struct npud_rsp {
	int32_t  status;       /* 0 on success, negative errno on failure */
	uint32_t version;      /* NPUD_PROTO_VERSION */
	uint64_t tensor_bytes; /* logical input bytes per slot */
	uint64_t head_bytes;   /* logical output bytes per slot */
	uint64_t alloc_tensor; /* dma-buf allocation size per slot (page aligned) */
	uint64_t alloc_head;   /* dma-buf allocation size per slot (page aligned) */
	uint64_t time_ns;      /* INIT: prepare/load ns; RUN: graphExecute ns */
};

/* Shared 4 KB page for sub-microsecond atomic doorbell IPC (little-endian). */
struct npud_doorbell {
	uint32_t req_seq;         /* client increments (release) to kick execution */
	uint32_t rsp_seq;         /* daemon sets = req_seq (release) when done */
	uint32_t slot;            /* 0 .. n_slots-1 */
	uint32_t stop;            /* 1 = client shutting down session */
	int32_t  status;          /* 0 on success, negative errno on error */
	uint32_t daemon_sleeping; /* 1 while daemon is in futex_wait(&req_seq) */
	uint32_t client_sleeping; /* 1 while client is in futex_wait(&rsp_seq) */
	uint32_t reserved;
	uint64_t time_ns;         /* pure QnnGraph_execute duration in ns */
};

/* Context binaries (version 3).
 *
 * A client sends PING first and uses these ops only when rsp.version >= 3:
 * an older npud reads a request's payload as the next request.
 *
 * CTX_LOAD: req.flags = payload length (16 .. NPUD_CTX_MAX_PAYLOAD),
 *   req.tw = req.th = 0. The payload is struct npud_ctx_load and then
 *   path_len bytes of the model reference (no NUL):
 *   - a model name ([A-Za-z0-9._-], not starting with '.'): the file
 *     NAME.bin in the first allowed model directory that has it;
 *   - an absolute path that resolves (symlinks followed) inside an allowed
 *     model directory;
 *   - with NPUD_CTX_LOAD_FD: one file descriptor sent with SCM_RIGHTS on the
 *     same sendmsg as the request header; its file must resolve inside an
 *     allowed model directory. path_len may be 0.
 *   Response on success: struct npud_rsp, struct npud_ctx_info, then
 *   n_inputs + n_outputs struct npud_ctx_tensor (inputs first), in one
 *   message that carries n_inputs + n_outputs dma-buf fds (SCM_RIGHTS, same
 *   order). rsp.tensor_bytes/head_bytes: summed logical input/output bytes;
 *   rsp.alloc_tensor/alloc_head: summed dma-buf sizes; rsp.time_ns: load ns.
 *   On failure: struct npud_rsp only, no fds.
 * CTX_RUN: req.flags = handle, req.tw = req.th = 0. The client has written
 *   the inputs into their dma-bufs; on status 0 the outputs are in theirs.
 *   rsp.time_ns: QnnGraph_execute ns.
 * CTX_UNLOAD: req.flags = handle. Closing the connection unloads every
 *   context the connection loaded.
 *
 * Status codes (negative errno): -EBUSY the NPU is reserved for a real-time
 * session (FSR 4 or frame generation); -ENOENT no such model; -EACCES the
 * file is outside the allowed model directories; -EBADF unknown handle;
 * -ENOSPC too many contexts loaded; -EINVAL malformed request or model;
 * -ENOMEM out of memory; -EIO QNN failed. */
#define NPUD_CTX_MAX_PAYLOAD     4096u
#define NPUD_CTX_MAX_TENSORS     16u /* inputs + outputs of one graph */
#define NPUD_CTX_MAX_RANK        8u
#define NPUD_CTX_NAME_LEN        64u
#define NPUD_CTX_MAX_PER_CLIENT  8u
#define NPUD_CTX_MAX_LOADED      16u /* all clients */
#define NPUD_CTX_LOAD_FD         0x1u /* npud_ctx_load.flags: an fd is attached */

/* npud_ctx_tensor.quant */
#define NPUD_CTX_QUANT_NONE         0u
#define NPUD_CTX_QUANT_SCALE_OFFSET 1u /* real = scale * (q + offset) */
#define NPUD_CTX_QUANT_OTHER        2u /* per-axis or other: not described */

struct npud_ctx_load {
	uint32_t flags;    /* NPUD_CTX_LOAD_* */
	uint32_t path_len; /* bytes of model reference after this struct */
	uint32_t reserved[2];
};

struct npud_ctx_info {
	uint32_t handle;    /* for CTX_RUN and CTX_UNLOAD; never 0 */
	uint32_t n_inputs;
	uint32_t n_outputs;
	uint32_t reserved;
	char     graph[NPUD_CTX_NAME_LEN]; /* graph name, NUL-terminated, first 63 bytes */
};

struct npud_ctx_tensor {
	char     name[NPUD_CTX_NAME_LEN]; /* tensor name, NUL-terminated */
	uint32_t dtype;   /* Qnn_DataType_t, e.g. 0x0232 FLOAT_32, 0x0032 INT_32, 0x0408 UFIXED_POINT_8 */
	uint32_t rank;
	uint32_t dims[NPUD_CTX_MAX_RANK];
	uint32_t quant;   /* NPUD_CTX_QUANT_* */
	float    scale;
	int32_t  offset;
	uint32_t reserved;
	uint64_t bytes;   /* logical bytes: product(dims) * element size */
	uint64_t alloc;   /* dma-buf size (page aligned); mmap this many bytes */
};

#endif /* NPUD_PROTO_H */
