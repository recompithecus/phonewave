// SPDX-License-Identifier: GPL-3.0-or-later
// Restricted trial only: the owner supplies an exclusive, capacity-limited
// mount with private export/ and staging/ directories. No other writers.
#define _GNU_SOURCE
#include "buildconf.h"
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <linux/openat2.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/syscall.h>
#include <unistd.h>
#include "mtp.h"
#include "mtp_constant.h"
#include "mtp_helpers.h"
#include "mtp_operations.h"
#include "mtp_sanitize.h"
#include "usb_gadget_fct.h"
#include "usbstring.h"

struct folders { int stage, dest; };

static int private_dir(int base, const char *name)
{
    struct open_how how = {
        .flags = O_RDONLY | O_DIRECTORY | O_CLOEXEC,
        .resolve = RESOLVE_NO_SYMLINKS | RESOLVE_BENEATH | RESOLVE_NO_XDEV,
    };
    int fd = syscall(SYS_openat2, base, name, &how, sizeof how);
    struct stat st;
    if (fd >= 0 && (fstat(fd, &st) || st.st_uid != geteuid() || (st.st_mode & 07777) != 0700)) {
        close(fd);
        return -1;
    }
    return fd;
}

static void release(struct folders f)
{
    if (f.stage >= 0) close(f.stage);
    if (f.dest >= 0) close(f.dest);
}

// Walk from the same parent mount, including for nested destination folders.
static int locate(mtp_ctx *ctx, const trial_upload *u, struct folders *f)
{
    char *root = mtp_get_storage_root(ctx, u->storage);
    if (!root || !strrchr(root, '/') || strcmp(strrchr(root, '/'), "/export")) return -1;
    char *base = strdup(root);
    if (!base) return -1;
    strrchr(base, '/')[1] = 0;
    int fd = open(base, O_DIRECTORY | O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    free(base);
    if (fd < 0) return -1;
    f->stage = private_dir(fd, "staging");
    f->dest = private_dir(fd, "export");
    close(fd);
    if (f->dest < 0 || f->stage < 0) goto fail;
    if (u->parent) {
        fs_entry *folder = get_entry_by_handle_and_storageid(ctx->fs_db, u->parent, u->storage);
        if (!folder || !(folder->flags & ENTRY_IS_DIR)) goto fail;
        char *path = build_full_path(ctx->fs_db, root, folder);
        size_t n = strlen(root);
        if (!path || strncmp(path, root, n) || path[n] != '/') {
            free(path);
            goto fail;
        }
        int child = private_dir(f->dest, path + n + 1);
        free(path);
        if (child < 0) goto fail;
        close(f->dest);
        f->dest = child;
    }
    return 0;
fail:
    release(*f);
    return -1;
}

static uint32_t reserve(mtp_ctx *ctx, trial_upload *u, int folder)
{
    uint32_t response;
    if (check_storage_access(ctx, u->storage, 1, &response)) return response;
    if (u->expected >= UINT32_MAX - sizeof(MTP_PACKET_HEADER)) return MTP_RESPONSE_OBJECT_TOO_LARGE;
    struct folders f;
    if (locate(ctx, u, &f)) return MTP_RESPONSE_ACCESS_DENIED;
    struct stat st;
    struct statvfs quota;
    response = MTP_RESPONSE_ACCESS_DENIED;
    if (!fstatat(f.dest, u->name, &st, AT_SYMLINK_NOFOLLOW) || errno != ENOENT) goto out;
    if (fstatvfs(f.stage, &quota) || !quota.f_frsize || (quota.f_files && !quota.f_favail) ||
        (u->expected + (uint64_t)quota.f_frsize - 1) / quota.f_frsize > quota.f_bavail) {
        response = MTP_RESPONSE_STORAGE_FULL;
        goto out;
    }
    if (folder) {
        if (u->expected || mkdirat(f.dest, u->name, 0700)) goto out;
        filefoundinfo info = {.isdirectory = 1};
        strcpy(info.filename, u->name);
        fs_entry *entry = add_entry(ctx->fs_db, &info, u->parent, u->storage);
        if (!entry) goto out;
        u->handle = entry->handle;
    } else {
        // Do not insert the handle in either index until the file is public.
        if (!ctx->fs_db->next_handle || ctx->fs_db->next_handle == UINT32_MAX) goto out;
        u->handle = ctx->fs_db->next_handle++;
        ctx->fs_db->upload = *u;
    }
    response = MTP_RESPONSE_OK;
out:
    release(f);
    return response;
}

uint32_t mtp_op_SendObjectInfo(mtp_ctx *ctx, MTP_PACKET_HEADER *cmd, int *size,
                               uint32_t *params, int *params_size)
{
    if (!ctx->fs_db) return MTP_RESPONSE_SESSION_NOT_OPEN;
    if (cmd->operation != MTP_CONTAINER_TYPE_COMMAND) return MTP_RESPONSE_INVALID_DATASET;
    int command_size = *size;
    // Register before waiting: cancel must interrupt this read even when the
    // host never sends metadata. Never take the generation from late data.
    uint64_t generation = transfer_begin(ctx);
    *size = read_usb(ctx->usb_ctx, ctx->rdbuffer2, ctx->usb_rd_buffer_max_size);
    if (transfer_end(ctx)) return MTP_RESPONSE_NO_RESPONSE;
    MTP_PACKET_HEADER *data = (void *)ctx->rdbuffer2;
    if (command_size != sizeof(*cmd) + 8 || cmd->length != command_size ||
        *size < (int)sizeof(*data) + 53 || data->length != *size ||
        data->operation != MTP_CONTAINER_TYPE_DATA || data->code != cmd->code ||
        data->tx_id != cmd->tx_id) return MTP_RESPONSE_INVALID_DATASET;
    unsigned char *body = (void *)(data + 1);
    unsigned count = body[52];
    if (count < 2 || *size < sizeof(*data) + 53 + 2 * count) return MTP_RESPONSE_INVALID_DATASET;
    uint16_t name[257] = {0};
    memcpy(name, body + 53, 2 * count);
    if (name[count - 1]) return MTP_RESPONSE_INVALID_DATASET;
    for (unsigned i = 0; i + 1 < count; ++i)
        if (!name[i]) return MTP_RESPONSE_INVALID_DATASET;
    trial_upload u = {.generation = generation, .storage = peek(cmd, 12, 4), .parent = peek(cmd, 16, 4),
                      .expected = peek(body, 8, 4)};
    if (u.parent == UINT32_MAX) u.parent = 0;
    if (unicode2charstring(u.name, name, sizeof u.name) ||
        sanitize_name(u.name, sizeof u.name) != 1 || strchr(u.name, '/'))
        return MTP_RESPONSE_INVALID_DATASET;
    if (pthread_mutex_lock(&ctx->inotify_mutex)) return MTP_RESPONSE_GENERAL_ERROR;
    pthread_mutex_lock(&ctx->cancel_mutex);
    uint32_t status = generation == ctx->cancel_generation && !ctx->cancel_req
        ? reserve(ctx, &u, peek(body, 4, 2) == MTP_FORMAT_ASSOCIATION)
        : MTP_RESPONSE_NO_RESPONSE;
    pthread_mutex_unlock(&ctx->cancel_mutex);
    pthread_mutex_unlock(&ctx->inotify_mutex);
    if (status == MTP_RESPONSE_OK) {
        params[0] = u.storage;
        params[1] = peek(cmd, 16, 4);
        params[2] = u.handle;
        *params_size = 12;
    }
    return status;
}

static uint32_t receive_file(mtp_ctx *ctx, int fd, MTP_PACKET_HEADER *data,
                             int *size, uint32_t expected)
{
    unsigned char *bytes = (void *)(data + 1);
    int length = *size - sizeof(*data);
    uint32_t written = 0;
    for (;;) {
        if (length < 0 || length > expected - written || ctx->cancel_req || shutdown_requested)
            return MTP_RESPONSE_INCOMPLETE_TRANSFER;
        while (length) {
            if (ctx->cancel_req) return MTP_RESPONSE_INCOMPLETE_TRANSFER;
            ssize_t n = write(fd, bytes, length);
            if (n < 0 && errno == EINTR && !ctx->cancel_req) continue;
            if (n <= 0) return posix_to_mtp_errcode(n ? errno : EIO);
            bytes += n;
            length -= n;
            written += n;
        }
        if (*size != ctx->usb_rd_buffer_max_size) break;
        if (ctx->cancel_req) return MTP_RESPONSE_INCOMPLETE_TRANSFER;
        bytes = ctx->rdbuffer2;
        *size = length = read_usb(ctx->usb_ctx, bytes, ctx->usb_rd_buffer_max_size);
    }
    struct stat st;
    if (written != expected || fstat(fd, &st) || st.st_size != expected)
        return MTP_RESPONSE_INCOMPLETE_TRANSFER;
    if (fsync(fd)) return posix_to_mtp_errcode(errno);
    return MTP_RESPONSE_OK;
}

static uint32_t stage(mtp_ctx *ctx, trial_upload *u, MTP_PACKET_HEADER *data, int *size)
{
    struct folders f;
    uint32_t status;
    if (check_storage_access(ctx, u->storage, 1, &status)) return status;
    if (locate(ctx, u, &f)) return MTP_RESPONSE_ACCESS_DENIED;
    uint64_t nonce;
    char temp[32];
    status = MTP_RESPONSE_GENERAL_ERROR;
    if (getrandom(&nonce, sizeof nonce, 0) != sizeof nonce) goto out;
    snprintf(temp, sizeof temp, "%016" PRIx64 ".partial", nonce);
    int fd = openat(f.stage, temp, O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (fd < 0) {
        status = posix_to_mtp_errcode(errno);
        goto out;
    }
    // A cancel before the first packet invalidates the reservation without
    // needing to wake the idle command reader. Hand off to active cancellation
    // under the same lock used for the final no-replace publication.
    pthread_mutex_lock(&ctx->cancel_mutex);
    int current = u->generation == ctx->cancel_generation;
    transfer_enter_locked(ctx, current);
    pthread_mutex_unlock(&ctx->cancel_mutex);
    status = current ? receive_file(ctx, fd, data, size, u->expected)
                     : MTP_RESPONSE_INCOMPLETE_TRANSFER;
    if (close(fd) && status == MTP_RESPONSE_OK) status = posix_to_mtp_errcode(errno);
    pthread_mutex_lock(&ctx->cancel_mutex);
    if (transfer_leave_locked(ctx) || u->generation != ctx->cancel_generation ||
        shutdown_requested || ((usb_gadget *)ctx->usb_ctx)->stop) {
        status = MTP_RESPONSE_NO_RESPONSE;
    } else if (status == MTP_RESPONSE_OK) {
        if (renameat2(f.stage, temp, f.dest, u->name, RENAME_NOREPLACE)) {
            status = posix_to_mtp_errcode(errno);
        } else {
            filefoundinfo info = {.size = u->expected};
            strcpy(info.filename, u->name);
            if (!alloc_reserved(ctx->fs_db, &info, u->parent, u->storage, u->handle))
                status = MTP_RESPONSE_GENERAL_ERROR;
        }
    }
    pthread_mutex_unlock(&ctx->cancel_mutex);
out:
    release(f);
    return status;
}

uint32_t mtp_op_SendObject(mtp_ctx *ctx, MTP_PACKET_HEADER *packet, int *size,
                           uint32_t *params, int *params_size)
{
    if (!ctx->fs_db) return MTP_RESPONSE_SESSION_NOT_OPEN;
    trial_upload *u = &ctx->fs_db->upload;
    if (!u->handle || u->generation != ctx->cancel_generation) {
        u->handle = 0;
        return MTP_RESPONSE_NO_VALID_OBJECT_INFO;
    }
    if (packet->operation == MTP_CONTAINER_TYPE_COMMAND && !u->armed &&
        *size == sizeof(*packet) && packet->length == *size) {
        u->tx = packet->tx_id;
        u->armed = 1;
        return MTP_RESPONSE_NO_RESPONSE;
    }
    trial_upload attempt = *u;
    u->handle = 0;
    if (attempt.armed && packet->operation == MTP_CONTAINER_TYPE_DATA && packet->tx_id != attempt.tx) {
        // The dispatcher uses this header to address the response to the pending command.
        packet->tx_id = attempt.tx;
        return MTP_RESPONSE_INCOMPLETE_TRANSFER;
    }
    if (!attempt.armed || packet->operation != MTP_CONTAINER_TYPE_DATA ||
        packet->length != sizeof(*packet) + attempt.expected)
        return MTP_RESPONSE_INCOMPLETE_TRANSFER;
    if (pthread_mutex_lock(&ctx->inotify_mutex)) return MTP_RESPONSE_GENERAL_ERROR;
    uint32_t status = stage(ctx, &attempt, packet, size);
    pthread_mutex_unlock(&ctx->inotify_mutex);
    return status;
}
