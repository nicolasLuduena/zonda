#ifdef __APPLE__
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/event.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static void kill_child_tree(pid_t child) {
    if (child > 0) {
        (void)kill(child, SIGKILL);
    }
    pid_t self = getpid();
    if (getpgrp() == self) {
        (void)kill(-self, SIGKILL);
    }
}

int32_t zondad_guard_mac_run(int32_t parent_pid, const uint8_t *packed, size_t packed_len) {
    if (parent_pid <= 0 || packed == NULL || packed_len == 0u) {
        return 1;
    }
    if (packed[packed_len - 1u] != 0u) {
        return 1;
    }
    if (getppid() != (pid_t)parent_pid) {
        return 1;
    }

    size_t argc = 0u;
    for (size_t i = 0u; i < packed_len; i++) {
        if (packed[i] == 0u) {
            argc++;
        }
    }
    if (argc == 0u) {
        return 1;
    }

    char **argv = (char **)calloc(argc + 1u, sizeof(char *));
    if (argv == NULL) {
        return 1;
    }
    size_t idx = 0u;
    size_t pos = 0u;
    while (pos < packed_len && idx < argc) {
        argv[idx++] = (char *)(packed + pos);
        while (pos < packed_len && packed[pos] != 0u) {
            pos++;
        }
        pos++;
    }
    argv[idx] = NULL;
    if (argv[0] == NULL || argv[0][0] == '\0') {
        free(argv);
        return 1;
    }

    pid_t child = fork();
    if (child < 0) {
        free(argv);
        return 1;
    }
    if (child == 0) {
        execvp(argv[0], argv);
        _exit(127);
    }
    free(argv);

    /* Release stdio pipes so the child owns EOF/broken-pipe semantics directly. */
    int devnull = open("/dev/null", O_RDWR);
    if (devnull >= 0) {
        (void)dup2(devnull, STDIN_FILENO);
        (void)dup2(devnull, STDOUT_FILENO);
        (void)dup2(devnull, STDERR_FILENO);
        if (devnull > STDERR_FILENO) {
            (void)close(devnull);
        }
    } else {
        (void)close(STDIN_FILENO);
        (void)close(STDOUT_FILENO);
        (void)close(STDERR_FILENO);
    }

    /* Intercept SIGTERM/SIGINT in kqueue so direct signals to the guard also terminate the child. */
    (void)signal(SIGTERM, SIG_IGN);
    (void)signal(SIGINT, SIG_IGN);

    int kq = kqueue();
    if (kq < 0) {
        kill_child_tree(child);
        return 1;
    }

    struct kevent changes[4];
    EV_SET(&changes[0], (uintptr_t)parent_pid, EVFILT_PROC, EV_ADD | EV_ONESHOT, NOTE_EXIT, 0, NULL);
    EV_SET(&changes[1], (uintptr_t)child, EVFILT_PROC, EV_ADD | EV_ONESHOT, NOTE_EXIT, 0, NULL);
    EV_SET(&changes[2], SIGTERM, EVFILT_SIGNAL, EV_ADD, 0, 0, NULL);
    EV_SET(&changes[3], SIGINT, EVFILT_SIGNAL, EV_ADD, 0, 0, NULL);

    int reg_parent_ok = (kevent(kq, &changes[0], 1, NULL, 0, NULL) == 0);
    if (!reg_parent_ok || getppid() != (pid_t)parent_pid) {
        (void)close(kq);
        kill_child_tree(child);
        return 1;
    }

    int reg_child_ok = (kevent(kq, &changes[1], 1, NULL, 0, NULL) == 0);
    (void)kevent(kq, &changes[2], 2, NULL, 0, NULL);

    if (!reg_child_ok) {
        int status = 0;
        while (waitpid(child, &status, 0) < 0 && errno == EINTR) {}
        (void)close(kq);
        if (WIFEXITED(status)) return WEXITSTATUS(status);
        if (WIFSIGNALED(status)) return 128 + WTERMSIG(status);
        return 1;
    }

    for (;;) {
        struct kevent ev;
        int n = kevent(kq, NULL, 0, &ev, 1, NULL);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            (void)close(kq);
            kill_child_tree(child);
            return 1;
        }
        if (n == 0) {
            continue;
        }
        if (ev.filter == EVFILT_PROC && (pid_t)ev.ident == (pid_t)parent_pid) {
            (void)close(kq);
            kill_child_tree(child);
            return 1;
        }
        if (ev.filter == EVFILT_SIGNAL) {
            (void)kill(child, (int)ev.ident);
            continue;
        }
        if (ev.filter == EVFILT_PROC && (pid_t)ev.ident == child) {
            int status = 0;
            while (waitpid(child, &status, 0) < 0 && errno == EINTR) {}
            (void)close(kq);
            if (WIFEXITED(status)) return WEXITSTATUS(status);
            if (WIFSIGNALED(status)) return 128 + WTERMSIG(status);
            return 1;
        }
    }
}
#endif
