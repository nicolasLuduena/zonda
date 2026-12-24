// desk-guard: subreaper and crash-proof process-group supervisor for a private desk.
//
// Starts CHILD in its own process group under PR_SET_CHILD_SUBREAPER with
// PR_SET_PDEATHSIG(SIGKILL). If desk-guard receives SIGTERM/SIGINT/SIGHUP, if an optional
// --watch-fd closes (caller crashed), or if CHILD exits, desk-guard cleanly terminates the
// child process group and any subreaped descendants, reaps every descendant, and removes
// the desk's runtime directory.
#define _GNU_SOURCE
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <ftw.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t stop_requested = 0;
static volatile sig_atomic_t child_changed = 0;
static int self_pipe[2] = { -1, -1 };

static void wake_loop(void) {
    char b = 1;
    if (self_pipe[1] >= 0) {
        ssize_t r = write(self_pipe[1], &b, 1);
        (void)r;
    }
}

static void on_stop_sig(int sig) {
    (void)sig;
    stop_requested = 1;
    wake_loop();
}

static void on_chld_sig(int sig) {
    (void)sig;
    child_changed = 1;
    wake_loop();
}

static int unlink_cb(const char *fpath, const struct stat *sb, int typeflag, struct FTW *ftwbuf) {
    (void)sb;
    (void)typeflag;
    (void)ftwbuf;
    return remove(fpath);
}

static void rm_tree(const char *path) {
    if (!path || !*path || strcmp(path, "/") == 0) return;
    nftw(path, unlink_cb, 64, FTW_DEPTH | FTW_PHYS);
}

static long long mono_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (long long)ts.tv_sec * 1000LL + ts.tv_nsec / 1000000LL;
}

static int reap_all_nonblock(pid_t main_child, int *main_exited, int *main_status) {
    for (;;) {
        int st = 0;
        pid_t p = waitpid(-1, &st, WNOHANG);
        if (p > 0) {
            if (p == main_child && main_exited) {
                *main_exited = 1;
                if (main_status) *main_status = st;
            }
            continue;
        }
        if (p == 0) return 1;
        if (errno == EINTR) continue;
        return errno != ECHILD;
    }
}

static void kill_direct_children(pid_t guard_pid, pid_t guard_pgid, int sig) {
    DIR *dir = opendir("/proc");
    if (!dir) return;
    struct dirent *de;
    while ((de = readdir(dir)) != NULL) {
        if (!isdigit((unsigned char)de->d_name[0])) continue;
        char *end = NULL;
        long pid_l = strtol(de->d_name, &end, 10);
        if (!end || *end != '\0' || pid_l <= 0) continue;
        pid_t pid = (pid_t)pid_l;
        if (pid == guard_pid) continue;

        char stat_path[64];
        snprintf(stat_path, sizeof stat_path, "/proc/%ld/stat", pid_l);
        FILE *fp = fopen(stat_path, "r");
        if (!fp) continue;
        char buf[1024];
        size_t n = fread(buf, 1, sizeof buf - 1, fp);
        fclose(fp);
        if (n == 0) continue;
        buf[n] = '\0';

        char *rp = strrchr(buf, ')');
        if (!rp || rp[1] != ' ') continue;
        char state = 0;
        long ppid_l = 0, pgrp_l = 0;
        if (sscanf(rp + 2, "%c %ld %ld", &state, &ppid_l, &pgrp_l) != 3) continue;
        if ((pid_t)ppid_l != guard_pid) continue;

        pid_t pgrp = (pid_t)pgrp_l;
        if (pgrp > 0 && pgrp != guard_pgid) {
            kill(-pgrp, sig);
        }
        kill(pid, sig);
    }
    closedir(dir);
}

int main(int argc, char **argv) {
    const char *rt_dir = NULL;
    int watch_fd = -1;
    int cmd_idx = -1;

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--rt") == 0 && i + 1 < argc) {
            rt_dir = argv[++i];
        } else if (strcmp(argv[i], "--watch-fd") == 0 && i + 1 < argc) {
            watch_fd = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--") == 0) {
            cmd_idx = i + 1;
            break;
        } else {
            fprintf(stderr, "desk-guard: unknown option %s\n", argv[i]);
            return 2;
        }
    }
    if (cmd_idx < 0 || cmd_idx >= argc) {
        fprintf(stderr, "usage: desk-guard [--rt DIR] [--watch-fd FD] -- CMD...\n");
        return 2;
    }

    if (setsid() < 0) {
        // Already session leader is fine; ensure we lead our own process group.
        setpgid(0, 0);
    }
    prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);

    if (pipe2(self_pipe, O_CLOEXEC | O_NONBLOCK) < 0) {
        perror("desk-guard: pipe2");
        return 1;
    }

    struct sigaction sa_stop;
    memset(&sa_stop, 0, sizeof sa_stop);
    sa_stop.sa_handler = on_stop_sig;
    sigaction(SIGTERM, &sa_stop, NULL);
    sigaction(SIGINT, &sa_stop, NULL);
    sigaction(SIGHUP, &sa_stop, NULL);

    struct sigaction sa_chld;
    memset(&sa_chld, 0, sizeof sa_chld);
    sa_chld.sa_handler = on_chld_sig;
    sa_chld.sa_flags = SA_NOCLDSTOP;
    sigaction(SIGCHLD, &sa_chld, NULL);

    pid_t guard_pid = getpid();
    pid_t guard_pgid = getpgrp();
    pid_t child = fork();
    if (child < 0) {
        perror("desk-guard: fork");
        return 1;
    }
    if (child == 0) {
        // Place the child subtree in its own process group so desk-guard's SIGKILL
        // fallback never kills desk-guard itself before rm_tree(rt_dir) runs.
        setpgid(0, 0);
        // Ensure child dies immediately if desk-guard is ever SIGKILL'd.
        prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0);
        if (getppid() != guard_pid) _exit(127);
        if (watch_fd >= 0) close(watch_fd);
        signal(SIGTERM, SIG_DFL);
        signal(SIGINT, SIG_DFL);
        signal(SIGHUP, SIG_DFL);
        signal(SIGCHLD, SIG_DFL);
        execvp(argv[cmd_idx], &argv[cmd_idx]);
        perror("desk-guard: execvp");
        _exit(127);
    }
    // Race-free with child's setpgid(0, 0): ensure child leads its own process group.
    setpgid(child, child);
    pid_t child_pgid = child;

    int main_exited = 0;
    int main_status = 0;

    while (!stop_requested && !main_exited) {
        struct pollfd fds[2];
        nfds_t nfds = 1;
        fds[0].fd = self_pipe[0];
        fds[0].events = POLLIN;
        fds[0].revents = 0;
        if (watch_fd >= 0) {
            fds[1].fd = watch_fd;
            fds[1].events = POLLIN | POLLHUP | POLLERR;
            fds[1].revents = 0;
            nfds = 2;
        }
        int r = poll(fds, nfds, 500);
        if (r > 0 && (fds[0].revents & POLLIN)) {
            char buf[64];
            while (read(self_pipe[0], buf, sizeof buf) > 0) {}
        }
        if (r > 0 && watch_fd >= 0 && (fds[1].revents & (POLLHUP | POLLERR | POLLIN))) {
            char buf[16];
            ssize_t n = read(watch_fd, buf, sizeof buf);
            if (n <= 0) {
                stop_requested = 1;
            }
        }
        if (child_changed) {
            child_changed = 0;
            reap_all_nonblock(child, &main_exited, &main_status);
        }
    }

    // Ignore termination signals while tearing down the child tree.
    signal(SIGTERM, SIG_IGN);
    signal(SIGINT, SIG_IGN);
    signal(SIGHUP, SIG_IGN);

    kill(-child_pgid, SIGTERM);
    kill_direct_children(guard_pid, guard_pgid, SIGTERM);
    long long deadline = mono_ms() + 1500;
    while (mono_ms() < deadline) {
        if (!reap_all_nonblock(child, &main_exited, &main_status)) break;
        usleep(20000);
    }

    // Force-kill anything remaining in the child process group or subreaped under desk-guard.
    if (reap_all_nonblock(child, &main_exited, &main_status)) {
        long long kill_deadline = mono_ms() + 1000;
        while (mono_ms() < kill_deadline) {
            kill(-child_pgid, SIGKILL);
            kill_direct_children(guard_pid, guard_pgid, SIGKILL);
            if (!reap_all_nonblock(child, &main_exited, &main_status)) break;
            usleep(10000);
        }
    }

    if (rt_dir && *rt_dir) {
        rm_tree(rt_dir);
    }

    if (!stop_requested && main_exited) {
        if (WIFEXITED(main_status)) {
            return WEXITSTATUS(main_status);
        }
        if (WIFSIGNALED(main_status)) {
            return 128 + WTERMSIG(main_status);
        }
    }
    return 0;
}
