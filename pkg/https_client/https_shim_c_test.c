// Standalone C23 sanitizer test suite for `pkg/https_client/https_shim.c`
// (compile with ASan+LSan+UBSan or TSan).
// Exercises async DNS lookup threads and HTTP requests against a local loopback
// server thread (including valid responses, oversized response rejection, invalid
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

static int run_http_get_host(const char *host, const char *pinned_ip, uint16_t port, const char *path, uint64_t max_bytes, int32_t expected_rc) {
    uint64_t req_h = 0;
    uint8_t err[512] = { 0 };
    const char *hdrs = "X-Client: zonda-test";
    int32_t rc = zonda_https_req_start(
        0u,
        (const uint8_t *)host, strlen(host), port,
        (const uint8_t *)pinned_ip, strlen(pinned_ip),
        (const uint8_t *)path, strlen(path),
        HTTPS_METHOD_GET,
        (const uint8_t *)hdrs, strlen(hdrs),
        NULL, 0, 0u,
        3000u, 3000u, max_bytes,
        NULL, 0,
        &req_h, err, sizeof(err)
    );
    if (rc != HTTPS_OK || req_h == 0) {
        fprintf(stderr, "req_start failed host=%s rc=%d err=%s\n", host, rc, (char *)err);
        return 1;
    }

    // Verify permanent CURLOPT_RESOLVE entry (no '+' prefix that expires after 60s).
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)req_h;
    if (!ctx->resolve_list || !ctx->resolve_list->data || ctx->resolve_list->data[0] == '+') {
        fprintf(stderr, "resolve_list missing or non-permanent: %s\n",
            (ctx->resolve_list && ctx->resolve_list->data) ? ctx->resolve_list->data : "(null)");
        zonda_https_req_destroy(req_h);
        return 1;
    }

    uint32_t done = 0;
    int32_t poll_rc = HTTPS_OK;
    for (int i = 0; i < 200 && !done; i++) {
        poll_rc = zonda_https_req_poll(req_h, 25u, &done, err, sizeof(err));
    }
    if (!done || poll_rc != expected_rc) {
        fprintf(stderr, "req_poll mismatch host=%s path=%s done=%u rc=%d expected=%d err=%s\n", host, path, done, poll_rc, expected_rc, (char *)err);
        zonda_https_req_destroy(req_h);
        return 1;
    }
    if (expected_rc == HTTPS_OK) {
        if (!ctx->socket_opened_pinned || ctx->dns_attempted) {
            fprintf(stderr, "unexpected pinning flags host=%s opened=%d dns=%d\n",
                host, ctx->socket_opened_pinned, ctx->dns_attempted);
            zonda_https_req_destroy(req_h);
            return 1;
        }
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

static int run_http_get(uint16_t port, const char *path, uint64_t max_bytes, int32_t expected_rc) {
    return run_http_get_host("127.0.0.1", "127.0.0.1", port, path, max_bytes, expected_rc);
}

static int test_classify_curl_result(void) {
    uint8_t err[256] = { 0 };

    // (a) ssrf_socket_mismatch is ALWAYS blocked, even with CURLE_OK / socket_opened_pinned / body_overflow.
    {
        HttpsReqCtx ctx = { 0 };
        ctx.ssrf_socket_mismatch = true;
        ctx.socket_opened_pinned = true;
        ctx.body_overflow = true;
        CHECK(classify_curl_result(&ctx, CURLE_OK, err, sizeof(err)) == HTTPS_ERR_SSRF_BLOCKED);
        CHECK(strstr((const char *)err, "SSRF-validated IP") != NULL);
    }

    // (b) code != CURLE_OK + dns_attempted -> HTTPS_ERR_SSRF_BLOCKED.
    {
        HttpsReqCtx ctx = { 0 };
        ctx.dns_attempted = true;
        CHECK(classify_curl_result(&ctx, CURLE_COULDNT_RESOLVE_HOST, err, sizeof(err)) == HTTPS_ERR_SSRF_BLOCKED);
        CHECK(strstr((const char *)err, "unexpected secondary DNS lookup blocked by SSRF pinning") != NULL);
        CHECK(classify_curl_result(&ctx, CURLE_ABORTED_BY_CALLBACK, err, sizeof(err)) == HTTPS_ERR_SSRF_BLOCKED);
    }

    // (c) code == CURLE_OK + socket_opened_pinned == false -> fail closed with HTTPS_ERR_SSRF_BLOCKED.
    {
        HttpsReqCtx ctx = { 0 };
        ctx.socket_opened_pinned = false;
        CHECK(classify_curl_result(&ctx, CURLE_OK, err, sizeof(err)) == HTTPS_ERR_SSRF_BLOCKED);
        CHECK(strstr((const char *)err, "SSRF-verified socket") != NULL);
    }

    // (d) code == CURLE_OK + socket_opened_pinned == true + dns_attempted == true -> HTTPS_OK
    //     (non-fatal auxiliary lookup blocked on wire while pinned socket completed transfer).
    {
        HttpsReqCtx ctx = { 0 };
        ctx.socket_opened_pinned = true;
        ctx.dns_attempted = true;
        CHECK(classify_curl_result(&ctx, CURLE_OK, err, sizeof(err)) == HTTPS_OK);
    }

    // (e) body_overflow + dns_attempted == true -> HTTPS_ERR_PAYLOAD_TOO_LARGE (not misclassified as SSRF).
    {
        HttpsReqCtx ctx = { 0 };
        ctx.socket_opened_pinned = true;
        ctx.dns_attempted = true;
        ctx.body_overflow = true;
        CHECK(classify_curl_result(&ctx, CURLE_WRITE_ERROR, err, sizeof(err)) == HTTPS_ERR_PAYLOAD_TOO_LARGE);
    }

    // (f) header_overflow / oom / timed_out take precedence over auxiliary dns_attempted.
    {
        HttpsReqCtx ctx = { 0 };
        ctx.dns_attempted = true;
        ctx.header_overflow = true;
        CHECK(classify_curl_result(&ctx, CURLE_WRITE_ERROR, err, sizeof(err)) == HTTPS_ERR_HEADERS_TOO_LARGE);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.dns_attempted = true;
        ctx.oom = true;
        CHECK(classify_curl_result(&ctx, CURLE_WRITE_ERROR, err, sizeof(err)) == HTTPS_ERR_OOM);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.dns_attempted = true;
        ctx.timed_out = true;
        CHECK(classify_curl_result(&ctx, CURLE_OPERATION_TIMEDOUT, err, sizeof(err)) == HTTPS_ERR_TIMEOUT);
    }

    // (g) Connect fallback classification: ONLY CURLE_COULDNT_CONNECT before any response started
    //     maps to HTTPS_ERR_CONNECT. Post-response errors, DNS resolve errors, and TLS failures NEVER do.
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        CHECK(classify_curl_result(&ctx, CURLE_COULDNT_CONNECT, err, sizeof(err)) == HTTPS_ERR_CONNECT);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        ctx.response_started = true;
        CHECK(classify_curl_result(&ctx, CURLE_COULDNT_CONNECT, err, sizeof(err)) == HTTPS_ERR_TRANSPORT);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        CHECK(classify_curl_result(&ctx, CURLE_COULDNT_RESOLVE_HOST, err, sizeof(err)) == HTTPS_ERR_TRANSPORT);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        CHECK(classify_curl_result(&ctx, CURLE_PEER_FAILED_VERIFICATION, err, sizeof(err)) == HTTPS_ERR_TLS);
    }

    // (h) Pre-connect timeout on a capped non-final attempt maps to HTTPS_ERR_CONNECT;
    //     post-connect, final-attempt, wall-clock, post-response, and DNS-attempted timeouts map to HTTPS_ERR_TIMEOUT.
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        ctx.has_connect_cap = true;
        ctx.connect_timed_out = true;
        ctx.tcp_connected = false;
        CHECK(classify_curl_result(&ctx, CURLE_ABORTED_BY_CALLBACK, err, sizeof(err)) == HTTPS_ERR_CONNECT);
        CHECK(classify_curl_result(&ctx, CURLE_OPERATION_TIMEDOUT, err, sizeof(err)) == HTTPS_ERR_CONNECT);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        ctx.has_connect_cap = true;
        ctx.tcp_connected = true;
        CHECK(classify_curl_result(&ctx, CURLE_OPERATION_TIMEDOUT, err, sizeof(err)) == HTTPS_ERR_TIMEOUT);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        ctx.has_connect_cap = false;
        ctx.tcp_connected = false;
        CHECK(classify_curl_result(&ctx, CURLE_OPERATION_TIMEDOUT, err, sizeof(err)) == HTTPS_ERR_TIMEOUT);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        ctx.has_connect_cap = true;
        ctx.connect_timed_out = true;
        ctx.timed_out = true;
        CHECK(classify_curl_result(&ctx, CURLE_ABORTED_BY_CALLBACK, err, sizeof(err)) == HTTPS_ERR_TIMEOUT);
        CHECK(classify_curl_result(&ctx, CURLE_OPERATION_TIMEDOUT, err, sizeof(err)) == HTTPS_ERR_TIMEOUT);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        ctx.has_connect_cap = true;
        ctx.response_started = true;
        CHECK(classify_curl_result(&ctx, CURLE_OPERATION_TIMEDOUT, err, sizeof(err)) == HTTPS_ERR_TIMEOUT);
    }
    {
        HttpsReqCtx ctx = { 0 };
        ctx.is_https = true;
        ctx.has_connect_cap = true;
        ctx.dns_attempted = true;
        CHECK(classify_curl_result(&ctx, CURLE_OPERATION_TIMEDOUT, err, sizeof(err)) == HTTPS_ERR_TIMEOUT);
    }
    // (i) ctx_check_abort enforces connect_deadline_ns ONLY before TCP connects; once tcp_connected,
    //     it clears has_connect_cap and lets TLS/transfer continue until deadline_ns.
    {
        uint64_t now = monotonic_now_ns();
        HttpsReqCtx ctx = { 0 };
        ctx.has_connect_cap = true;
        ctx.connect_deadline_ns = now - 1000ULL;
        ctx.deadline_ns = now + 60000000000ULL;
        ctx.tcp_connected = false;
        CHECK(ctx_check_abort(&ctx) == true);
        CHECK(ctx.connect_timed_out == true);
        CHECK(ctx.timed_out == false);
    }
    {
        uint64_t now = monotonic_now_ns();
        HttpsReqCtx ctx = { 0 };
        ctx.has_connect_cap = true;
        ctx.connect_deadline_ns = now - 1000ULL;
        ctx.deadline_ns = now + 60000000000ULL;
        ctx.tcp_connected = true;
        CHECK(ctx_check_abort(&ctx) == false);
        CHECK(ctx.has_connect_cap == false);
        CHECK(ctx.connect_timed_out == false);
        CHECK(ctx.timed_out == false);
    }

    return 0;
}

static int test_windows_native_ca_and_clock(uint16_t port) {
    // 1. Windows system CA roots use CURLSSLOPT_NATIVE_CA ONLY when HTTPS && custom_ca_pem is absent.
#ifdef CURLSSLOPT_NATIVE_CA
    CHECK(tls_ssl_options_for_platform(true, 0, true) == (long)CURLSSLOPT_NATIVE_CA);
#else
    CHECK(tls_ssl_options_for_platform(true, 0, true) == 0L);
#endif
    CHECK(tls_ssl_options_for_platform(true, 64, true) == 0L);
    CHECK(tls_ssl_options_for_platform(false, 0, true) == 0L);
    CHECK(tls_ssl_options_for_platform(true, 0, false) == 0L);
    CHECK(tls_ssl_options_for_platform(true, 64, false) == 0L);

    // 2. Real req_start with custom CA PEM keeps ssl_options == 0L (strict isolation, no native CA).
    uint64_t h_custom = 0;
    uint8_t err[256] = { 0 };
    const char *fake_pem = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
    CHECK(zonda_https_req_start(
        1u, (const uint8_t *)"pinned.zonda.test", 17, port,
        (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3,
        HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0u,
        2000u, 2000u, 1024u, (const uint8_t *)fake_pem, strlen(fake_pem),
        &h_custom, err, sizeof(err)
    ) == HTTPS_OK);
    CHECK(((HttpsReqCtx *)(uintptr_t)h_custom)->ssl_options == 0L);
    CHECK(((HttpsReqCtx *)(uintptr_t)h_custom)->loaded_win_ca_bundle == false);
    zonda_https_req_destroy(h_custom);

    // 2b. PEM bundle validator accepts real PEM framing and rejects empty, truncated, NUL, or oversized data.
    CHECK(zonda_pem_bundle_looks_valid((const uint8_t *)fake_pem, strlen(fake_pem)) == true);
    CHECK(zonda_pem_bundle_looks_valid(NULL, 0) == false);
    CHECK(zonda_pem_bundle_looks_valid((const uint8_t *)"not a pem", 9) == false);
    const char *missing_end = "-----BEGIN CERTIFICATE-----\nMIIB\n";
    CHECK(zonda_pem_bundle_looks_valid((const uint8_t *)missing_end, strlen(missing_end)) == false);
    const char *wrong_order = "-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\n";
    CHECK(zonda_pem_bundle_looks_valid((const uint8_t *)wrong_order, strlen(wrong_order)) == false);
    const uint8_t nul_pem[] = "-----BEGIN CERTIFICATE-----\0-----END CERTIFICATE-----\n";
    CHECK(zonda_pem_bundle_looks_valid(nul_pem, sizeof(nul_pem) - 1) == false);
    CHECK(zonda_pem_bundle_looks_valid((const uint8_t *)fake_pem, ZONDA_WIN_CA_BUNDLE_MAX_BYTES + 1) == false);

    // 3. Real req_start without custom CA PEM matches platform policy.
    uint64_t h_sys = 0;
    CHECK(zonda_https_req_start(
        1u, (const uint8_t *)"pinned.zonda.test", 17, port,
        (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3,
        HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0u,
        2000u, 2000u, 1024u, NULL, 0,
        &h_sys, err, sizeof(err)
    ) == HTTPS_OK);
#if defined(_WIN32) && defined(CURLSSLOPT_NATIVE_CA)
    CHECK(((HttpsReqCtx *)(uintptr_t)h_sys)->ssl_options == (long)CURLSSLOPT_NATIVE_CA);
#else
    CHECK(((HttpsReqCtx *)(uintptr_t)h_sys)->ssl_options == 0L);
#endif
    zonda_https_req_destroy(h_sys);

    // 4. Monotonic clock helper is non-zero and non-decreasing.
    uint64_t t0 = zonda_https_now_ns();
    uint64_t t1 = zonda_https_now_ns();
    CHECK(t0 > 0 && t1 >= t0);
    return 0;
}

static int test_connect_error_and_ipv6_pinning(uint16_t live_port) {
    // Allocate a guaranteed-closed loopback port by binding and immediately closing.
    int tmp_fd = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(tmp_fd >= 0);
    struct sockaddr_in addr = { 0 };
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = 0;
    CHECK(bind(tmp_fd, (struct sockaddr *)&addr, sizeof(addr)) == 0);
    socklen_t alen = sizeof(addr);
    CHECK(getsockname(tmp_fd, (struct sockaddr *)&addr, &alen) == 0);
    uint16_t closed_port = ntohs(addr.sin_port);
    close(tmp_fd);

    // 1. Connecting to closed port returns HTTPS_ERR_CONNECT with response_started == false and no DNS.
    uint64_t req_h = 0;
    uint8_t err[512] = { 0 };
    CHECK(zonda_https_req_start(
        0u, (const uint8_t *)"pinned.zonda.test", 17, closed_port,
        (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3,
        HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0u,
        1500u, 3000u, 1024u, NULL, 0, &req_h, err, sizeof(err)
    ) == HTTPS_OK);
    uint32_t done = 0;
    int32_t poll_rc = HTTPS_OK;
    for (int i = 0; i < 200 && !done; i++) {
        poll_rc = zonda_https_req_poll(req_h, 25u, &done, err, sizeof(err));
    }
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)req_h;
    CHECK(done == 1u);
    CHECK(poll_rc == HTTPS_ERR_CONNECT);
    CHECK(ctx->has_connect_cap == true);
    CHECK(ctx->response_started == false);
    CHECK(ctx->dns_attempted == false);
    CHECK(ctx->socket_opened_pinned == true);
    zonda_https_req_destroy(req_h);

    // 1b. Post-connect timeout on a capped attempt (/slow) clears has_connect_cap once TCP connects
    //     and returns HTTPS_ERR_TIMEOUT, never HTTPS_ERR_CONNECT.
    uint64_t slow_cap_h = 0;
    CHECK(zonda_https_req_start(
        0u, (const uint8_t *)"pinned.zonda.test", 17, live_port,
        (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/slow", 5,
        HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0u,
        100u, 180u, 1024u, NULL, 0, &slow_cap_h, err, sizeof(err)
    ) == HTTPS_OK);
    CHECK(((HttpsReqCtx *)(uintptr_t)slow_cap_h)->has_connect_cap == true);
    done = 0;
    poll_rc = HTTPS_OK;
    for (int i = 0; i < 200 && !done; i++) {
        poll_rc = zonda_https_req_poll(slow_cap_h, 25u, &done, err, sizeof(err));
    }
    CHECK(done == 1u);
    CHECK(poll_rc == HTTPS_ERR_TIMEOUT);
    CHECK(((HttpsReqCtx *)(uintptr_t)slow_cap_h)->tcp_connected == true);
    CHECK(((HttpsReqCtx *)(uintptr_t)slow_cap_h)->has_connect_cap == false);
    zonda_https_req_destroy(slow_cap_h);

    // 2. IPv6 candidate pinning formats bracketed permanent CURLOPT_RESOLVE and sets pinned_af == AF_INET6.
    uint64_t v6_h = 0;
    CHECK(zonda_https_req_start(
        0u, (const uint8_t *)"pinned.zonda.test", 17, live_port,
        (const uint8_t *)"::1", 3, (const uint8_t *)"/ok", 3,
        HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0u,
        1500u, 3000u, 1024u, NULL, 0, &v6_h, err, sizeof(err)
    ) == HTTPS_OK);
    HttpsReqCtx *v6_ctx = (HttpsReqCtx *)(uintptr_t)v6_h;
    CHECK(v6_ctx->pinned_af == AF_INET6);
    CHECK(v6_ctx->resolve_list != NULL && v6_ctx->resolve_list->data != NULL);
    CHECK(v6_ctx->resolve_list->data[0] != '+');
    CHECK(strstr(v6_ctx->resolve_list->data, ":[::1]") != NULL);
    // Dialing closed [::1]:live_port (server listens only on 127.0.0.1) fails with HTTPS_ERR_CONNECT,
    // then falling back to 127.0.0.1:live_port succeeds cleanly.
    done = 0;
    poll_rc = HTTPS_OK;
    for (int i = 0; i < 200 && !done; i++) {
        poll_rc = zonda_https_req_poll(v6_h, 25u, &done, err, sizeof(err));
    }
    CHECK(done == 1u);
    CHECK(poll_rc == HTTPS_ERR_CONNECT);
    CHECK(v6_ctx->response_started == false);
    CHECK(v6_ctx->dns_attempted == false);
    zonda_https_req_destroy(v6_h);

    CHECK(run_http_get_host("pinned.zonda.test", "127.0.0.1", live_port, "/ok", 1024u, HTTPS_OK) == 0);
    return 0;
}

static int test_unpinned_dns_and_socket_mismatch_blocked(uint16_t port) {
    // 1. Removing the pinned CURLOPT_RESOLVE entry forces libcurl to invoke zonda_block_dns_resolver,
    //    which aborts the transfer and classifies as HTTPS_ERR_SSRF_BLOCKED with zero socket opened.
    uint64_t req_h = 0;
    uint8_t err[512] = { 0 };
    const char *host = "pinned.zonda.test";
    const char *pinned_ip = "127.0.0.1";
    CHECK(zonda_https_req_start(
        0u,
        (const uint8_t *)host, strlen(host), port,
        (const uint8_t *)pinned_ip, strlen(pinned_ip),
        (const uint8_t *)"/ok", 3,
        HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0u,
        3000u, 3000u, 1024u, NULL, 0,
        &req_h, err, sizeof(err)
    ) == HTTPS_OK);

    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)req_h;
    char remove_entry[128];
    snprintf(remove_entry, sizeof(remove_entry), "-%s:%u", host, (unsigned)port);
    struct curl_slist *remove_list = curl_slist_append(NULL, remove_entry);
    CHECK(remove_list != NULL);
    CHECK(curl_easy_setopt(ctx->easy, CURLOPT_RESOLVE, remove_list) == CURLE_OK);

    uint32_t done = 0;
    int32_t poll_rc = HTTPS_OK;
    for (int i = 0; i < 200 && !done; i++) {
        poll_rc = zonda_https_req_poll(req_h, 25u, &done, err, sizeof(err));
    }
    CHECK(done == 1u);
    CHECK(poll_rc == HTTPS_ERR_SSRF_BLOCKED);
    CHECK(ctx->dns_attempted == true);
    CHECK(ctx->socket_opened_pinned == false);
    CHECK(strstr((const char *)err, "unexpected secondary DNS lookup blocked by SSRF pinning") != NULL);

    zonda_https_req_destroy(req_h);
    curl_slist_free_all(remove_list);

    // 2. Direct opensocket verification rejects any mismatched sockaddr without setting socket_opened_pinned.
    HttpsReqCtx mismatch_ctx = { 0 };
    mismatch_ctx.pinned_af = AF_INET;
    CHECK(inet_pton(AF_INET, "127.0.0.1", mismatch_ctx.pinned_addr) == 1);
    mismatch_ctx.pinned_port_net = htons(port);

    struct curl_sockaddr bad_addr = { 0 };
    bad_addr.family = AF_INET;
    bad_addr.socktype = SOCK_STREAM;
    bad_addr.protocol = IPPROTO_TCP;
    bad_addr.addrlen = sizeof(struct sockaddr_in);
    struct sockaddr_in *sin = (struct sockaddr_in *)&bad_addr.addr;
    sin->sin_family = AF_INET;
    sin->sin_port = htons(port);
    CHECK(inet_pton(AF_INET, "127.0.0.2", &sin->sin_addr) == 1);

    CHECK(zonda_pinned_opensocket(&mismatch_ctx, CURLSOCKTYPE_IPCXN, &bad_addr) == CURL_SOCKET_BAD);
    CHECK(mismatch_ctx.ssrf_socket_mismatch == true);
    CHECK(mismatch_ctx.socket_opened_pinned == false);

    // 3. zonda_block_dns_resolver allows at most one local parse when allow_ipv6_literal_parse is set,
    //    and blocks every subsequent call (or any call when allow_ipv6_literal_parse is false).
    {
        HttpsReqCtx v6_ctx = { 0 };
        v6_ctx.allow_ipv6_literal_parse = true;
        CHECK(zonda_block_dns_resolver(NULL, NULL, &v6_ctx) == 0);
        CHECK(v6_ctx.ipv6_literal_parsed == true);
        CHECK(v6_ctx.dns_attempted == false);
        CHECK(zonda_block_dns_resolver(NULL, NULL, &v6_ctx) == 1);
        CHECK(v6_ctx.dns_attempted == true);
    }
    {
        HttpsReqCtx strict_ctx = { 0 };
        CHECK(zonda_block_dns_resolver(NULL, NULL, &strict_ctx) == 1);
        CHECK(strict_ctx.dns_attempted == true);
    }

    return 0;
}

typedef struct {
    uint16_t port;
    int rc;
} ReqThreadArg;

static void *req_worker(void *arg) {
    ReqThreadArg *a = (ReqThreadArg *)arg;
    for (int i = 0; i < 4; i++) {
        if (run_http_get(a->port, "/ok", 1024u, HTTPS_OK) != 0) {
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

    // 1. Adversarial argument validation (leading '-'/'+' host prefixes, zero timeout, NULL+nonzero len).
    uint64_t h = 0;
    uint8_t err[256] = { 0 };
    CHECK(zonda_https_dns_start((const uint8_t *)"bad\nhost", 8, 443, 1000, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    CHECK(zonda_https_req_start(0, (const uint8_t *)"127.0.0.1", 9, 80, (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"no-leading-slash", 16, HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0, 1000, 1000, 1024, NULL, 0, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    CHECK(zonda_https_req_start(0, (const uint8_t *)"-pinned.zonda.test", 18, 80, (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3, HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0, 1000, 1000, 1024, NULL, 0, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    CHECK(zonda_https_req_start(0, (const uint8_t *)"+pinned.zonda.test", 18, 80, (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3, HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0, 1000, 1000, 1024, NULL, 0, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    CHECK(zonda_https_req_start(0, (const uint8_t *)"127.0.0.1", 9, 80, (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3, HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0, 0, 1000, 1024, NULL, 0, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    CHECK(zonda_https_req_start(1, (const uint8_t *)"127.0.0.1", 9, 443, (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3, HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0, 1000, 1000, 1024, NULL, 32, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    CHECK(zonda_https_req_start(0, (const uint8_t *)"127.0.0.1", 9, 80, (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3, HTTPS_METHOD_GET, NULL, 16, NULL, 0, 0, 1000, 1000, 1024, NULL, 0, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    CHECK(zonda_https_req_start(0, (const uint8_t *)"127.0.0.1", 9, 80, (const uint8_t *)"127.0.0.1", 9, (const uint8_t *)"/ok", 3, HTTPS_METHOD_POST, NULL, 0, NULL, 16, 1, 1000, 1000, 1024, NULL, 0, &h, err, sizeof(err)) == HTTPS_ERR_INVALID_ARG);
    zonda_https_dns_destroy(0);
    zonda_https_req_destroy(0);

    // 2. Unit tests for classify_curl_result SSRF / pinning / overflow precedence.
    CHECK(test_classify_curl_result() == 0);

    // 3. Loopback HTTP server checks (IP literal, domain hostname pinned to 127.0.0.1,
    //    oversized response, unpinned DNS blocking, early teardown, concurrent threads).
    LoopbackServer srv = { 0 };
    pthread_t srv_th;
    CHECK(start_loopback_server(&srv, &srv_th) == 0);

    CHECK(run_http_get(srv.port, "/ok", 1024u, HTTPS_OK) == 0);
    CHECK(run_http_get_host("pinned.zonda.test", "127.0.0.1", srv.port, "/ok", 1024u, HTTPS_OK) == 0);
    CHECK(run_http_get(srv.port, "/big", 512u, HTTPS_ERR_PAYLOAD_TOO_LARGE) == 0);
    CHECK(test_unpinned_dns_and_socket_mismatch_blocked(srv.port) == 0);
    CHECK(test_windows_native_ca_and_clock(srv.port) == 0);
    CHECK(test_connect_error_and_ipv6_pinning(srv.port) == 0);

    // Early teardown mid-request (mirrors `stopped` / `scope_cancelled()` cancellation).
    uint64_t slow_h = 0;
    const char *host = "127.0.0.1";
    CHECK(zonda_https_req_start(0, (const uint8_t *)host, strlen(host), srv.port, (const uint8_t *)host, strlen(host), (const uint8_t *)"/slow", 5, HTTPS_METHOD_GET, NULL, 0, NULL, 0, 0, 3000u, 3000u, 1024u, NULL, 0, &slow_h, err, sizeof(err)) == HTTPS_OK);
    uint32_t done = 0;
    (void)zonda_https_req_poll(slow_h, 20u, &done, err, sizeof(err));
    zonda_https_req_destroy(slow_h);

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
