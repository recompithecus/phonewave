/* npud's QNN state: the HTP backend and device, the burst power vote, and
 * the dma-buf tensors QNN reads and writes. */
#define _GNU_SOURCE
#include "npud-core.h"

#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/dma-heap.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#include "QnnMem.h"

pthread_mutex_t g_exec_mu = PTHREAD_MUTEX_INITIALIZER;
QNN_INTERFACE_VER_TYPE g_q;
static Qnn_LogHandle_t g_log = NULL;
Qnn_BackendHandle_t g_be = NULL;
Qnn_DeviceHandle_t g_dev = NULL;
QnnHtpDevice_PerfInfrastructure_t g_perf;
int g_has_perf = 0;
uint32_t g_power_id = 0;
int g_burst_active = 0;
double g_last_run = 0.0;
void (*g_remote_register_buf)(void *buf, int size, int fd) = NULL;

static void qnn_logcb(const char *fmt, QnnLog_Level_t level, uint64_t ts, va_list args)
{
	(void)ts;
	if (level > QNN_LOG_LEVEL_WARN)
		return;
	fprintf(stderr, "qnn: ");
	vfprintf(stderr, fmt, args);
	fprintf(stderr, "\n");
}

void set_burst(int enable)
{
	if (!g_has_perf || g_burst_active == enable)
		return;
	QnnHtpPerfInfrastructure_PowerConfig_t dcvs;
	memset(&dcvs, 0, sizeof(dcvs));
	dcvs.option = QNN_HTP_PERF_INFRASTRUCTURE_POWER_CONFIGOPTION_DCVS_V3;
	QnnHtpPerfInfrastructure_DcvsV3_t *v = &dcvs.dcvsV3Config;
	v->contextId = g_power_id;
	v->setDcvsEnable = 1;
	v->setSleepLatency = 1;
	v->setSleepDisable = 1;
	v->setBusParams = 1;
	v->setCoreParams = 1;

	QnnHtpPerfInfrastructure_PowerConfig_t latency;
	memset(&latency, 0, sizeof(latency));
	latency.option = QNN_HTP_PERF_INFRASTRUCTURE_POWER_CONFIGOPTION_RPC_CONTROL_LATENCY;

	QnnHtpPerfInfrastructure_PowerConfig_t polling;
	memset(&polling, 0, sizeof(polling));
	polling.option = QNN_HTP_PERF_INFRASTRUCTURE_POWER_CONFIGOPTION_RPC_POLLING_TIME;

	QnnHtpPerfInfrastructure_PowerConfig_t hmx_to;
	memset(&hmx_to, 0, sizeof(hmx_to));
	hmx_to.option = QNN_HTP_PERF_INFRASTRUCTURE_POWER_CONFIGOPTION_HMX_TIMEOUT_INTERVAL_US;

	QnnHtpPerfInfrastructure_PowerConfig_t hmx_v2;
	memset(&hmx_v2, 0, sizeof(hmx_v2));
	hmx_v2.option = QNN_HTP_PERF_INFRASTRUCTURE_POWER_CONFIGOPTION_HMX_V2;

	QnnHtpPerfInfrastructure_PowerConfig_t ddr_perf;
	memset(&ddr_perf, 0, sizeof(ddr_perf));
	ddr_perf.option = QNN_HTP_PERF_INFRASTRUCTURE_POWER_CONFIGOPTION_DDR_PERF_MODE;

	if (enable) {
		v->dcvsEnable = 1;
		v->powerMode = QNN_HTP_PERF_INFRASTRUCTURE_POWERMODE_PERFORMANCE_MODE;
		v->sleepLatency = 40;
		v->sleepDisable = 0;
		v->busVoltageCornerMin = DCVS_VOLTAGE_VCORNER_SVS;
		v->busVoltageCornerTarget = DCVS_VOLTAGE_VCORNER_MAX_VOLTAGE_CORNER;
		v->busVoltageCornerMax = DCVS_VOLTAGE_VCORNER_MAX_VOLTAGE_CORNER;
		v->coreVoltageCornerMin = DCVS_VOLTAGE_VCORNER_SVS;
		v->coreVoltageCornerTarget = DCVS_VOLTAGE_VCORNER_MAX_VOLTAGE_CORNER;
		v->coreVoltageCornerMax = DCVS_VOLTAGE_VCORNER_MAX_VOLTAGE_CORNER;
		latency.rpcControlLatencyConfig = 40;
		polling.rpcPollingTimeConfig = 500;
		hmx_to.hmxTimeoutIntervalUsConfig = 2000;
		hmx_v2.hmxV2Config.hmxPickDefault = 0;
		hmx_v2.hmxV2Config.hmxVoltageCornerMin = DCVS_EXP_VCORNER_SVS;
		hmx_v2.hmxV2Config.hmxVoltageCornerTarget = DCVS_EXP_VCORNER_MAX;
		hmx_v2.hmxV2Config.hmxVoltageCornerMax = DCVS_EXP_VCORNER_MAX;
		hmx_v2.hmxV2Config.hmxPerfMode = QNN_HTP_PERF_INFRASTRUCTURE_CLK_PERF_HIGH;
		ddr_perf.ddrPerfModeConfig = 1;
	} else {
		v->dcvsEnable = 1;
		v->powerMode = QNN_HTP_PERF_INFRASTRUCTURE_POWERMODE_POWER_SAVER_MODE;
		v->sleepLatency = 1000;
		v->sleepDisable = 0;
		v->busVoltageCornerMin = DCVS_VOLTAGE_VCORNER_MIN_VOLTAGE_CORNER;
		v->busVoltageCornerTarget = DCVS_VOLTAGE_VCORNER_SVS;
		v->busVoltageCornerMax = DCVS_VOLTAGE_VCORNER_NOM;
		v->coreVoltageCornerMin = DCVS_VOLTAGE_VCORNER_MIN_VOLTAGE_CORNER;
		v->coreVoltageCornerTarget = DCVS_VOLTAGE_VCORNER_SVS;
		v->coreVoltageCornerMax = DCVS_VOLTAGE_VCORNER_NOM;
		latency.rpcControlLatencyConfig = 1000;
		polling.rpcPollingTimeConfig = 0;
		hmx_to.hmxTimeoutIntervalUsConfig = 10000;
		hmx_v2.hmxV2Config.hmxPickDefault = 1;
		ddr_perf.ddrPerfModeConfig = 0;
	}
	if (enable) {
		const QnnHtpPerfInfrastructure_PowerConfig_t *configs[] = {&dcvs, &latency, &polling, &hmx_to, &hmx_v2, NULL};
		Qnn_ErrorHandle_t e = g_perf.setPowerConfig(g_power_id, configs);
		if (e != QNN_SUCCESS) {
			fprintf(stderr, "npud: full setPowerConfig(1) failed (%lu), retrying core+poll\n",
				(unsigned long)e);
			const QnnHtpPerfInfrastructure_PowerConfig_t *fb[] = {&dcvs, &latency, &polling, NULL};
			e = g_perf.setPowerConfig(g_power_id, fb);
		}
		if (e == QNN_SUCCESS) {
			g_burst_active = 1;
			fprintf(stderr, "npud: HTP power burst\n");
		} else {
			fprintf(stderr, "npud: setPowerConfig(1) failed: %lu\n", (unsigned long)e);
		}
	} else {
		const QnnHtpPerfInfrastructure_PowerConfig_t *configs[] = {&dcvs, &latency, &polling, &hmx_to, &hmx_v2, NULL};
		Qnn_ErrorHandle_t e = g_perf.setPowerConfig(g_power_id, configs);
		if (e != QNN_SUCCESS) {
			const QnnHtpPerfInfrastructure_PowerConfig_t *fb[] = {&dcvs, &latency, &polling, NULL};
			e = g_perf.setPowerConfig(g_power_id, fb);
		}
		if (e == QNN_SUCCESS) {
			g_burst_active = 0;
			fprintf(stderr, "npud: HTP power idle\n");
		} else {
			fprintf(stderr, "npud: setPowerConfig(0) failed: %lu\n", (unsigned long)e);
		}
	}
}

int heap_alloc(size_t alloc_size, void **map_out)
{
	int heap = open("/dev/dma_heap/system", O_RDWR | O_CLOEXEC);
	if (heap < 0)
		return -errno;
	struct dma_heap_allocation_data a = {
		.len = alloc_size,
		.fd_flags = O_RDWR | O_CLOEXEC,
	};
	if (ioctl(heap, DMA_HEAP_IOCTL_ALLOC, &a) < 0) {
		int e = -errno;
		close(heap);
		return e;
	}
	close(heap);
	void *m = mmap(NULL, alloc_size, PROT_READ | PROT_WRITE, MAP_SHARED, a.fd, 0);
	if (m == MAP_FAILED) {
		int e = -errno;
		close(a.fd);
		return e;
	}
	*map_out = m;
	return a.fd;
}

int mem_register_shape(Qnn_ContextHandle_t ctx, int fd, void *map, size_t alloc_size, uint32_t rank,
		       uint32_t *dims, Qnn_DataType_t dtype, Qnn_MemHandle_t *out_h)
{
	g_remote_register_buf(map, (int)alloc_size, fd);
	Qnn_MemDescriptor_t d = QNN_MEM_DESCRIPTOR_INIT;
	d.memShape.numDim = rank;
	d.memShape.dimSize = dims;
	d.dataType = dtype;
	d.memType = QNN_MEM_TYPE_ION;
	d.ionInfo.fd = fd;
	Qnn_MemHandle_t h = NULL;
	Qnn_ErrorHandle_t e = g_q.memRegister(ctx, &d, 1, &h);
	if (e != QNN_SUCCESS) {
		fprintf(stderr, "npud: memRegister failed: %lu\n", (unsigned long)e);
		g_remote_register_buf(map, (int)alloc_size, -1);
		return -EIO;
	}
	*out_h = h;
	return 0;
}

int mem_register(Qnn_ContextHandle_t ctx, int fd, void *map, size_t alloc_size,
		 uint32_t *dims, Qnn_DataType_t dtype, Qnn_MemHandle_t *out_h)
{
	return mem_register_shape(ctx, fd, map, alloc_size, 4, dims, dtype, out_h);
}

Qnn_Tensor_t mk_io_tensor(uint32_t id, const char *nm, Qnn_TensorType_t type,
				 Qnn_DataType_t dt, uint32_t *dims)
{
	Qnn_Tensor_t t = QNN_TENSOR_INIT;
	t.version = QNN_TENSOR_VERSION_1;
	t.v1.id = id;
	t.v1.name = nm;
	t.v1.type = type;
	t.v1.dataFormat = QNN_TENSOR_DATA_FORMAT_DENSE;
	t.v1.dataType = dt;
	t.v1.rank = 4;
	t.v1.dimensions = dims;
	t.v1.memType = QNN_TENSORMEMTYPE_RAW;
	t.v1.quantizeParams.encodingDefinition = QNN_DEFINITION_DEFINED;
	t.v1.quantizeParams.quantizationEncoding = QNN_QUANTIZATION_ENCODING_SCALE_OFFSET;
	t.v1.quantizeParams.scaleOffsetEncoding.scale = 1.0f;
	t.v1.quantizeParams.scaleOffsetEncoding.offset = 0;
	return t;
}

int init_qnn(const char *qnn_dir)
{
	void *rpc = dlopen("libcdsprpc.so", RTLD_NOW | RTLD_LOCAL);
	g_remote_register_buf = rpc ? dlsym(rpc, "remote_register_buf") : NULL;
	if (!g_remote_register_buf) {
		fprintf(stderr, "npud: failed to load remote_register_buf from libcdsprpc.so: %s\n",
			dlerror());
		return -ENOENT;
	}

	void *so = NULL;
	const char *qdir = qnn_dir;
	if (qdir && qdir[0]) {
		char p[512];
		snprintf(p, sizeof(p), "%s/libQnnHtp.so", qdir);
		so = dlopen(p, RTLD_NOW | RTLD_LOCAL);
	}
	if (!so)
		so = dlopen("libQnnHtp.so", RTLD_NOW | RTLD_LOCAL);
	if (!so) {
		fprintf(stderr, "npud: dlopen libQnnHtp.so failed: %s\n", dlerror());
		return -ENOENT;
	}

	typedef Qnn_ErrorHandle_t (*ProvidersFn)(const QnnInterface_t ***, uint32_t *);
	ProvidersFn get_prov = (ProvidersFn)dlsym(so, "QnnInterface_getProviders");
	if (!get_prov) {
		fprintf(stderr, "npud: QnnInterface_getProviders missing\n");
		return -ENOENT;
	}
	const QnnInterface_t **prov = NULL;
	uint32_t n = 0;
	if (get_prov(&prov, &n) != QNN_SUCCESS || !n) {
		fprintf(stderr, "npud: getProviders failed\n");
		return -EIO;
	}
	g_q = prov[0]->QNN_INTERFACE_VER_NAME;
	if (g_q.logCreate)
		g_q.logCreate(qnn_logcb, QNN_LOG_LEVEL_WARN, &g_log);
	if (g_q.backendCreate(g_log, NULL, &g_be) != QNN_SUCCESS) {
		fprintf(stderr, "npud: backendCreate failed\n");
		return -EIO;
	}
	if (g_q.deviceCreate && g_q.deviceCreate(g_log, NULL, &g_dev) != QNN_SUCCESS)
		g_dev = NULL;

	QnnDevice_Infrastructure_t infra = NULL;
	if (g_q.deviceGetInfrastructure &&
	    g_q.deviceGetInfrastructure(&infra) == QNN_SUCCESS && infra) {
		g_perf = ((QnnHtpDevice_Infrastructure_t *)infra)->perfInfra;
		if (g_perf.createPowerConfigId &&
		    g_perf.createPowerConfigId(0, 0, &g_power_id) == QNN_SUCCESS) {
			g_has_perf = 1;
		}
	}
	return 0;
}
