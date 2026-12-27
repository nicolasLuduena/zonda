// Standalone C23 sanitizer test suite for `pkg/https_client/https_shim.c`
// (compile with ASan+LSan+UBSan or TSan).
// Exercises cancel tokens, async DNS lookup threads, and HTTP requests against a local loopback
// server thread (including valid responses, oversized response rejection, cancellation, invalid
// arguments, and concurrent multi-threaded stress).
#include "https_shim.c"

#include <arpa/inet.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#ifdef MSG_NOSIGNAL
#define ZONDA_SEND_FLAGS MSG_NOSIGNAL
#else
#define ZONDA_SEND_FLAGS 0
#endif

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

typedef struct {
    int listen_fd;
    uint16_t port;
    atomic_int stop;
} LoopbackServer;

static void *server_thread(void *arg) {
    LoopbackServer *srv = (LoopbackServer *)arg;
    while (!atomic_load_explicit(&srv->stop, memory_order_acquire)) {
        struct timeval tv = { .tv_sec = 0, .tv_usec = 50000 };
        fd_set rfds;
        FD_ZERO(&rfds);
        FD_SET(srv->listen_fd, &rfds);
        int sel = select(srv->listen_fd + 1, &rfds, NULL, NULL, &tv);
        if (sel <= 0) continue;
        int cfd = accept(srv->listen_fd, NULL, NULL);
        if (cfd < 0) continue;

        char req[2048];
        ssize_t n = recv(cfd, req, sizeof(req) - 1, 0);
        if (n > 0) {
            req[n] = '\0';
            if (strstr(req, "GET /big ")) {
                const char *hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Zonda: big\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n";
                (void)send(cfd, hdr, strlen(hdr), ZONDA_SEND_FLAGS);
                char body[4096];
                memset(body, 'A', sizeof(body));
                (void)send(cfd, body, sizeof(body), ZONDA_SEND_FLAGS);
            } else if (strstr(req, "GET /slow ")) {
                for (int i = 0; i < 40 && !atomic_load_explicit(&srv->stop, memory_order_acquire); i++) {
                    usleep(10000);
                }
                const char *resp = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow";
                (void)send(cfd, resp, strlen(resp), ZONDA_SEND_FLAGS);
            } else {
                const char *resp =
                    "HTTP/1.1 200 OK\r\n"
                    "Content-Type: application/json\r\n"
                    "X-Test-Header: hello-zonda\r\n"
                    "Content-Length: 11\r\n"
                    "Connection: close\r\n\r\n"
                    "{\"ok\":true}";
                (void)send(cfd, resp, strlen(resp), ZONDA_SEND_FLAGS);
            }
        }
        close(cfd);
    }
    return NULL;
}

static int start_loopback_server(LoopbackServer *srv, pthread_t *th) {
    srv->listen_fd = socket(AF_INET, SOCK_STREAM, 0);
    if (srv->listen_fd < 0) return -1;
    int one = 1;
    setsockopt(srv->listen_fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
    struct sockaddr_in addr = { 0 };
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = 0;
    if (bind(srv->listen_fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        close(srv->listen_fd);
        return -1;
    }
    socklen_t alen = sizeof(addr);
    if (getsockname(srv->listen_fd, (struct sockaddr *)&addr, &alen) != 0) {
        close(srv->listen_fd);
        return -1;
    }
    srv->port = ntohs(addr.sin_port);
    if (listen(srv->listen_fd, 32) != 0) {
        close(srv->listen_fd);
        return -1;
    }
    atomic_store_explicit(&srv->stop, 0, memory_order_release);
    if (pthread_create(th, NULL, server_thread, srv) != 0) {
        close(srv->listen_fd);
        return -1;
    }
    return 0;
}

static int run_http_get(uint16_t port, const char *path, uint64_t max_bytes, uint64_t cancel_h, int32_t expected_rc) {
    uint64_t req_h = 0;
    uint8_t err[512] = { 0 };
    const char *host = "127.0.0.1";
    const char *hdrs = "X-Client\x1f""zonda-test\x1e";
    int32_t rc = zonda_https_req_start(
        0u,
        (const uint8_t *)host, strlen(host), port,
        (const uint8_t *)host, strlen(host),
        (const uint8_t *)path, strlen(path),
        HTTPS_METHOD_GET,
        (const uint8_t *)hdrs, strlen(hdrs),
        NULL, 0, 0u,
        3000u, max_bytes,
        NULL, 0, cancel_h,
        &req_h, err, sizeof(err)
    );
    if (rc != HTTPS_OK || req_h == 0) {
        fprintf(stderr, "req_start failed rc=%d err=%s\n", rc, (char *)err);
        return 1;
    }

    uint32_t done = 0;
    int32_t poll_rc = HTTPS_OK;
    for (int i = 0; i < 200 && !done; i++) {
        poll_rc = zonda_https_req_poll(req_h, 25u, &done, err, sizeof(err));
    }
    if (!done || poll_rc != expected_rc) {
        fprintf(stderr, "req_poll mismatch path=%s done=%u rc=%d expected=%d err=%s\n", path, done, poll_rc, expected_rc, (char *)err);
        zonda_https_req_destroy(req_h);
        return 1;
    }
    if (expected_rc == HTTPS_OK) {
        if (zonda_https_req_status(req_h) != 200u) {
            zonda_https_req_destroy(req_h);
            return 1;
        }
        uint64_t blen = zonda_https_req_body_len(req_h);
        uint8_t body[128] = { 0 };
        uint64_t copied = zonda_https_req_copy_body(req_h, body, sizeof(body));
        if (blen != 11u || copied != 11u || memcmp(body, "{\"ok\":true}", 11) != 0) {
            zonda_https_req_destroy(req_h);
            return 1;
        }
        uint64_t hc = zonda_https_req_header_count(req_h);
        if (hc == 0) {
            zonda_https_req_destroy(req_h);
            return 1;
        }
        uint8_t hname[128] = { 0 }, hval[128] = { 0 };
        uint64_t nlen = 0, vlen = 0;
        if (zonda_https_req_copy_header(req_h, 0, hname, sizeof(hname), hval, sizeof(hval), &nlen, &vlen) != HTTPS_OK) {
            zonda_https_req_destroy(req_h);
            return 1;
        }
    }
    zonda_https_req_destroy(req_h);
    return 0;
}

typedef struct {
    uint16_t port;
    int rc;
} ReqThreadArg;

static void *req_worker(void *arg) {
    ReqThreadArg *a = (ReqThreadArg *)arg;
    for (int i = 0; i < 4; i++) {
        if (run_http_get(a->port, "/ok", 1024u, 0, HTTPS_OK) != 0) {
            a->rc = 1;
            return NULL;
        }
        // Concurrent DNS lookup of localhost.
        uint64_t dh = 0;
        uint8_t err[256] = { 0 }, ips[256] = { 0 };
        uint32_t done = 0;
        uint64_t left = 0, ips_len = 0;
        if (zonda_https_dns_start((const uint8_t *)"localhost", 9, a->port, 2000u, &dh, err, sizeof(err)) != HTTPS_OK) {
            a->rc = 1;
            return NULL;
        }
        for (int p = 0; p < 100 && !done; p++) {
            (void)zonda_https_dns_poll(dh, 20u, &done, &left, ips, sizeof(ips), &ips_len, err, sizeof(err));
        }
        zonda_https_dns_destroy(dh);
        if (!done || ips_len == 0) {
            a->rc = 1;
            return NULL;
        }
    }
    a->rc = 0;
    return NULL;
}

int main(void) {
    signal(SIGPIPE, SIG_IGN);

    // 1. Cancel token refcount & signal checks.
    uint64_t c = zonda_https_cancel_new();
    CHECK(c != 0);
    CHECK(zonda_https_cancel_is_set(c) == 0);
    uint64_t c2 = zonda_https_cancel_retain(c);
    CHECK(c2 == c);
    zonda_https_cancel_signal(c);
    CHECK(zonda_https_cancel_is_set(c2) == 1);
    zonda_https_cancel_release(c);
    CHECK(zonda_https_cancel_is_set(c2) == 1);
    zonda_https_cancel_release(c2);
    zonda_https_cancel_release(0);

    // 2. Adversarial argument validation.
    uint64_t h = 0;
    uint8_t err[256] = { 0 };
    CHECK(zonda_https_dns_start((const uint8_t *)"bad\nhost", 8, 443, 1000, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    CHECK(zonda_https_req_start(0, (const uint8_t *)"127.0.0.1", 9, 80, (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"no-leading-slash", 16, HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0, 1000, 1024, NULL, 0, 0, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    zonda_https_dns_destroy(0);
    zonda_https_req_destroy(0);

    // 3. Loopback HTTP server checks (valid, oversized response, cancelled slow request, concurrent threads).
    LoopbackServer srv = { 0 };
    pthread_t srv_th;
    CHECK(start_loopback_server(&srv, &srv_th) == 0);

    CHECK(run_http_get(srv.port, "/ok", 1024u, 0, HTTPS_OK) == 0);
    CHECK(run_http_get(srv.port, "/big", 512u, 0, HTTPS_ERR_PAYLOAD_TOO_LARGE) == 0);

    // Cancellation mid-request.
    uint64_t cancel_h = zonda_https_cancel_new();
    CHECK(cancel_h != 0);
    uint64_t slow_h = 0;
    const char *host = "127.0.0.1";
    CHECK(zonda_https_req_start(0, (const uint8_t *)host, strlen(host), srv.port, (const uint8_t *)host, strlen(host), (const uint8_t *)"/slow", 5, HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0, 3000u, 1024u, NULL, 0, cancel_h, &slow_h, err, sizeof(err)) == HTTPS_OK);
    uint32_t done = 0;
    (void)zonda_https_req_poll(slow_h, 20u, &done, err, sizeof(err));
    zonda_https_cancel_signal(cancel_h);
    int32_t prc = HTTPS_OK;
    for (int i = 0; i < 100 && !done; i++) {
        prc = zonda_https_req_poll(slow_h, 20u, &done, err, sizeof(err));
    }
    CHECK(done == 1 && prc == HTTPS_ERR_CANCELLED);
    zonda_https_req_destroy(slow_h);
    zonda_https_cancel_release(cancel_h);

    // Concurrent HTTP + DNS threads (TSan + LSan stress).
    ReqThreadArg args[4];
    pthread_t workers[4];
    for (int i = 0; i < 4; i++) {
        args[i] = (ReqThreadArg){ .port = srv.port, .rc = 1 };
        CHECK(pthread_create(&workers[i], NULL, req_worker, &args[i]) == 0);
    }
    for (int i = 0; i < 4; i++) {
        pthread_join(workers[i], NULL);
        CHECK(args[i].rc == 0);
    }

    atomic_store_explicit(&srv.stop, 1, memory_order_release);
    pthread_join(srv_th, NULL);
    close(srv.listen_fd);

    printf("https_shim_c_test: PASS\n");
    return 0;
}
