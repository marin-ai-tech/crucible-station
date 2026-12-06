/* Trusted local test host only: no production, sandbox or arbitrary plugin API. */
#define _GNU_SOURCE
#include "../plugin-abi-lab/lab_abi.h"
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#ifdef LAB_CRUCIBLE_TICK_HOST
#define LAB_HOST_ID "crucible-loop-tick-lab-v1"
#define HOST_MINOR LAB_PRESET_HOST_MINOR
#define HOST_CAPS (LAB_CAP_TICK | LAB_CAP_ROUND_PRESET)
#else
#define HOST_MINOR LAB_HOST_MINOR
#define HOST_CAPS LAB_CAP_TICK
#ifndef LAB_HOST_ID
#define LAB_HOST_ID "kernel-lab-bound-host-v1"
#endif
#endif
static const char identity[] = LAB_HOST_ID;

#ifdef TEST_HOST_MARKER_PATH
__attribute__((constructor)) static void test_host_marker(void) {
    int fd = open(TEST_HOST_MARKER_PATH, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (fd >= 0) close(fd);
}
#endif

static ssize_t plain(int fd, void *data, size_t length) {
    char control[CMSG_SPACE(sizeof(int))] = {0};
    struct iovec iov = { .iov_base = data, .iov_len = length };
    struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1,
                          .msg_control = control, .msg_controllen = sizeof(control) };
    ssize_t n = recvmsg(fd, &msg, 0);
    return n < 0 || (msg.msg_flags & (MSG_TRUNC | MSG_CTRUNC)) || CMSG_FIRSTHDR(&msg) ? -1 : n;
}

#ifdef LAB_CRUCIBLE_TICK_HOST
struct lab_tick_results {
    uint64_t first;
    uint64_t second;
    int32_t status;
    uint8_t map_sha256[32];
};
extern struct lab_tick_results crucible_lab_run_ticks(lab_tick_fn callback,
                                                      const uint8_t *preset,
                                                      uint32_t preset_length,
                                                      int32_t has_map);

int crucible_lab_serve_ready(uint16_t port) {
    const unsigned char ready[] = {'L', (unsigned char)port, (unsigned char)(port >> 8)};
    return send(3, ready, sizeof(ready), MSG_NOSIGNAL) == (ssize_t)sizeof(ready) ? 0 : -1;
}

int crucible_lab_stop_requested(void) {
    char command;
    const ssize_t n = recv(3, &command, sizeof(command), MSG_DONTWAIT | MSG_TRUNC);
    return n >= 0 || (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR);
}

int crucible_lab_run_host(void) {
#else
int main(void) {
#endif
    const int channel = 3;
    unsigned char challenge[17];
    if (plain(channel, challenge, sizeof(challenge)) != (ssize_t)sizeof(challenge) || challenge[0] != 'C') return 2;
    unsigned char hello[17 + sizeof(identity) - 1];
    hello[0] = 'H';
    memcpy(hello + 1, challenge + 1, 16);
    memcpy(hello + 17, identity, sizeof(identity) - 1);
    if (send(channel, hello, sizeof(hello), MSG_NOSIGNAL) != (ssize_t)sizeof(hello)) return 3;
#ifdef TEST_STALL_PATH
    int marker = open(TEST_STALL_PATH, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (marker < 0) return 12;
    char pid[32];
    int pid_size = snprintf(pid, sizeof(pid), "%ld\n", (long)getpid());
    if (pid_size <= 0 || (size_t)pid_size >= sizeof(pid) || write(marker, pid, (size_t)pid_size) != pid_size) {
        close(marker); return 12;
    }
    close(marker);
    for (;;) pause();
#endif
    unsigned char command[33];
    char control[CMSG_SPACE(sizeof(int))] = {0};
    struct iovec iov = { .iov_base = command, .iov_len = sizeof(command) };
    struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1,
                          .msg_control = control, .msg_controllen = sizeof(control) };
    if (recvmsg(channel, &msg, 0) != (ssize_t)sizeof(command) ||
        memcmp(command + 1, challenge + 1, 16) || (msg.msg_flags & (MSG_TRUNC | MSG_CTRUNC))) return 4;
    int has_map = 0;
#ifdef LAB_CRUCIBLE_TICK_HOST
    if (command[0] == 'G') has_map = 1;
    if (command[0] == 'B') has_map = 2;
    if (command[0] == 'N') has_map = 3;
    if (command[0] == 'A') has_map = 4;
#endif
    if (command[0] != 'P' && !has_map) return 4;
    struct cmsghdr *cmsg = CMSG_FIRSTHDR(&msg);
    if (!cmsg || cmsg->cmsg_level != SOL_SOCKET || cmsg->cmsg_type != SCM_RIGHTS ||
        cmsg->cmsg_len != CMSG_LEN(sizeof(int)) || CMSG_NXTHDR(&msg, cmsg)) return 5;
    int fd;
    memcpy(&fd, CMSG_DATA(cmsg), sizeof(fd));
    uint64_t device, inode;
    memcpy(&device, command + 17, 8);
    memcpy(&inode, command + 25, 8);
    struct stat st;
    int seals = fcntl(fd, F_GET_SEALS);
    const int required = F_SEAL_WRITE | F_SEAL_GROW | F_SEAL_SHRINK | F_SEAL_SEAL;
    if (seals < 0 || (seals & required) != required || fstat(fd, &st) || !S_ISREG(st.st_mode) ||
        st.st_size < 64 || (uint64_t)st.st_dev != device || (uint64_t)st.st_ino != inode) {
        close(fd); return 6;
    }
    if (has_map) {
        struct stat map;
        int map_seals = fcntl(STDIN_FILENO, F_GET_SEALS);
        if (map_seals < 0 || (map_seals & required) != required ||
            fstat(STDIN_FILENO, &map) || !S_ISREG(map.st_mode) ||
            (map.st_dev == st.st_dev && map.st_ino == st.st_ino) ||
            map.st_size < 1 ||
            map.st_size > (has_map >= 2 ? 1536 * 1024 + 8 : 1024 * 1024)) {
            close(fd); return 6;
        }
    }
    char path[64];
    int path_length = snprintf(path, sizeof(path), "/proc/self/fd/%d", fd);
    if (path_length < 0 || (size_t)path_length >= sizeof(path)) { close(fd); return 6; }
    /* Trusted native constructors can run here, before descriptor validation. */
    void *library = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!library) { close(fd); return 7; }
    void *symbol = dlsym(library, "crucible_lab_entry");
    lab_entry_fn entry = NULL;
    if (!symbol || sizeof(entry) != sizeof(symbol)) { dlclose(library); close(fd); return 8; }
    memcpy(&entry, &symbol, sizeof(entry));
    const struct lab_plugin_v1 *plugin = entry();
    if (!plugin || plugin->size < sizeof(*plugin) || plugin->abi_major != LAB_ABI_MAJOR ||
        plugin->min_host_minor > HOST_MINOR || plugin->reserved ||
        (plugin->required_capabilities & ~HOST_CAPS) || !plugin->tick) {
        dlclose(library); close(fd); return 9;
    }
    uint64_t first = 0, second = 0;
    unsigned char outcome = 'O';
    uint8_t map_sha256[32] = {0};
#ifdef LAB_CRUCIBLE_TICK_HOST
    uint8_t preset[LAB_MAX_ROUND_PRESET] = {0};
    uint32_t preset_length = 0;
    int provides_preset = (plugin->required_capabilities & LAB_CAP_ROUND_PRESET) != 0;
    if (provides_preset) {
        void *preset_symbol = dlsym(library, "crucible_lab_round_preset");
        lab_round_preset_fn read_preset = NULL;
        if (!preset_symbol || sizeof(read_preset) != sizeof(preset_symbol)) {
            dlclose(library); close(fd); return 9;
        }
        memcpy(&read_preset, &preset_symbol, sizeof(read_preset));
        if (read_preset(preset, sizeof(preset), &preset_length) ||
            !preset_length || preset_length > sizeof(preset)) {
            dlclose(library); close(fd); return 9;
        }
    }
    if (has_map && !provides_preset) { dlclose(library); close(fd); return 9; }
    struct lab_tick_results results = crucible_lab_run_ticks(plugin->tick, preset, preset_length, has_map);
    if (has_map && results.status == 2) {
        outcome = 'D';
        first = results.first;
        second = results.second;
    } else if (has_map == 4 && results.status == 8) {
        outcome = 'A';
        first = results.first;
        second = results.second;
    } else if (has_map == 3 && results.status >= 4 && results.status <= 7) {
        const unsigned char live_outcomes[] = {'N', 'V', 'T', 'E'};
        outcome = live_outcomes[results.status - 4];
        first = results.first;
        second = results.second;
    } else if (has_map && results.status == 3) {
        outcome = 'W';
        first = results.first;
        second = results.second;
    } else if (results.status != 0) {
        outcome = 'F';
    } else {
        outcome = has_map ? 'M' : (provides_preset ? 'R' : 'O');
        first = results.first;
        second = results.second;
    }
    memcpy(map_sha256, results.map_sha256, sizeof(map_sha256));
#else
    if (plugin->tick(3, &first) || plugin->tick(9, &second)) {
        dlclose(library); close(fd); return 10;
    }
#endif
    unsigned char reply[81];
    size_t reply_size = has_map ? sizeof(reply) : 49;
    reply[0] = outcome;
    memcpy(reply + 1, challenge + 1, 16);
    memcpy(reply + 17, &device, 8);
    memcpy(reply + 25, &inode, 8);
    memcpy(reply + 33, &first, 8);
    memcpy(reply + 41, &second, 8);
    if (has_map) memcpy(reply + 49, map_sha256, sizeof(map_sha256));
    int good;
#ifdef TEST_EXTRA_REPLY_FD
    int extra = open("/dev/null", O_RDONLY | O_CLOEXEC);
    if (extra < 0) { dlclose(library); close(fd); return 13; }
    char extra_control[CMSG_SPACE(sizeof(int))] = {0};
    struct iovec reply_iov = { .iov_base = reply, .iov_len = reply_size };
    struct msghdr reply_msg = { .msg_iov = &reply_iov, .msg_iovlen = 1,
                                .msg_control = extra_control, .msg_controllen = sizeof(extra_control) };
    struct cmsghdr *extra_header = CMSG_FIRSTHDR(&reply_msg);
    extra_header->cmsg_level = SOL_SOCKET;
    extra_header->cmsg_type = SCM_RIGHTS;
    extra_header->cmsg_len = CMSG_LEN(sizeof(extra));
    memcpy(CMSG_DATA(extra_header), &extra, sizeof(extra));
    good = sendmsg(channel, &reply_msg, MSG_NOSIGNAL) == (ssize_t)reply_size;
    close(extra);
#else
    good = send(channel, reply, reply_size, MSG_NOSIGNAL) == (ssize_t)reply_size;
#endif
    dlclose(library);
    close(fd);
    if (!good) return 11;
    return outcome == 'F' || outcome == 'D' ? 10 : 0;
}
