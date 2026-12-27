// Standalone C23 sanitizer test suite for `media_import.c` (compile with ASan+LSan+UBSan or TSan).
// Exercises hashing, filesystem inspection, bounded reads, directory listing, video/audio probing,
// WAV extraction, asset copy/reflink, fault injection error paths, and concurrent probing.
#include "media_import.c"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

typedef struct {
    const char *vid;
    const char *aud;
    int rc;
} ProbeThreadArg;

static void *probe_worker(void *arg) {
    ProbeThreadArg *a = (ProbeThreadArg *)arg;
    int64_t fields[32] = { 0 };
    uint8_t codec[64] = { 0 }, err[512] = { 0 };
    uint64_t codec_len = 0;
    int32_t err_no = 0;
    for (int i = 0; i < 6; i++) {
        if (m2_probe_video((const uint8_t *)a->vid, strlen(a->vid), fields, 32, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) != 0) {
            a->rc = 1;
            return NULL;
        }
        if (m2_probe_audio((const uint8_t *)a->aud, strlen(a->aud), fields, 32, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) != 0) {
            a->rc = 1;
            return NULL;
        }
    }
    a->rc = 0;
    return NULL;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <tmp_dir> <fixtures_dir>\n", argv[0]);
        return 2;
    }
    const char *tmp = argv[1];
    const char *fix = argv[2];

    uint8_t hex[65] = { 0 }, err[512] = { 0 };
    int32_t err_no = 0;

    // 1. SHA-256 file.
    char abc_path[512];
    snprintf(abc_path, sizeof(abc_path), "%s/abc_sha.bin", tmp);
    FILE *af = fopen(abc_path, "wb");
    CHECK(af && fwrite("abc", 1, 3, af) == 3 && fclose(af) == 0);
    CHECK(m2_sha256_file((const uint8_t *)abc_path, strlen(abc_path), hex, sizeof(hex), err, sizeof(err), &err_no) == 0);
    CHECK(memcmp(hex, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", 64) == 0);

    char vid[512], aud[512], wide8k[512], img[512], corrupt[512], sym[512];
    snprintf(vid, sizeof(vid), "%s/p5_av_sample.mp4", fix);
    snprintf(aud, sizeof(aud), "%s/media_cover.mp3", fix);
    snprintf(wide8k, sizeof(wide8k), "%s/media_wide_8k.mp4", fix);
    snprintf(img, sizeof(img), "%s/a2_sample_quad.png", fix);
    snprintf(corrupt, sizeof(corrupt), "%s/corrupt_mi.bin", tmp);
    snprintf(sym, sizeof(sym), "%s/sym_mi.mp4", tmp);

    FILE *cf = fopen(corrupt, "wb");
    CHECK(cf && fwrite("corrupt-media-data", 1, 18, cf) == 18 && fclose(cf) == 0);
    (void)zonda_unlink_utf8(sym);
    CHECK(m2_symlink((const uint8_t *)vid, strlen(vid), (const uint8_t *)sym, strlen(sym)) == 0);

    CHECK(m2_sha256_file((const uint8_t *)corrupt, strlen(corrupt), hex, sizeof(hex), err, sizeof(err), &err_no) == 0);

    // 2. Inspect, read bounded, canonicalize, list_dir, lstat, chmod, truncate.
    uint8_t magic[64] = { 0 }, canon[1024] = { 0 }, rbuf[128] = { 0 }, names[4096] = { 0 };
    uint64_t magic_len = 0, size_bytes = 0, canon_len = 0, read_len = 0, names_len = 0;
    int32_t read_errno = 0;
    CHECK(m2_inspect_source((const uint8_t *)img, strlen(img), magic, sizeof(magic), &magic_len, &size_bytes, canon, sizeof(canon), &canon_len, err, sizeof(err), &err_no) == 0);
    CHECK(magic_len >= 8 && size_bytes > 0 && canon_len > 0);
    CHECK(m2_read_regular_bounded((const uint8_t *)corrupt, strlen(corrupt), 64, rbuf, sizeof(rbuf), &read_len, err, sizeof(err), &err_no) == 0);
    CHECK(read_len == 18);
    CHECK(m2_canonicalize_dir((const uint8_t *)tmp, strlen(tmp), canon, sizeof(canon), &canon_len, err, sizeof(err), &err_no) == 0);
    int64_t info[16] = { 0 };
    CHECK(m2_inspect_entry((const uint8_t *)corrupt, strlen(corrupt), info, 16, canon, sizeof(canon), &canon_len, &err_no) == 0);
    CHECK(m2_lstat_info((const uint8_t *)sym, strlen(sym), info, 16) == 0);
    CHECK(m2_list_dir_bounded((const uint8_t *)tmp, strlen(tmp), 64, names, sizeof(names), &names_len, &read_errno, &err_no) == 0);
    CHECK(m2_is_same_filesystem((const uint8_t *)tmp, strlen(tmp), (const uint8_t *)corrupt, strlen(corrupt)) == 1);
    CHECK(m2_chmod((const uint8_t *)corrupt, strlen(corrupt), 0644u) == 0);
    CHECK(m2_truncate((const uint8_t *)corrupt, strlen(corrupt), 10u) == 0);

    // 3. Probe video & audio (valid, 8K SAR, corrupt, traversal).
    int64_t fields[32] = { 0 };
    uint8_t codec[64] = { 0 };
    uint64_t codec_len = 0;
    CHECK(m2_probe_video((const uint8_t *)vid, strlen(vid), fields, 32, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == 0);
    CHECK(m2_probe_video((const uint8_t *)wide8k, strlen(wide8k), fields, 32, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == 0);
    CHECK(m2_probe_video((const uint8_t *)corrupt, strlen(corrupt), fields, 32, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) != 0);
    CHECK(m2_probe_video((const uint8_t *)"../x.mp4", 8, fields, 32, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) != 0);
    CHECK(m2_probe_audio((const uint8_t *)aud, strlen(aud), fields, 32, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == 0);

    // 4. Extract audio WAV (success + limit exceeded).
    char wav_out[512], wav_small[512];
    snprintf(wav_out, sizeof(wav_out), "%s/extracted.wav", tmp);
    snprintf(wav_small, sizeof(wav_small), "%s/extracted_small.wav", tmp);
    uint64_t sample_count = 0, actual_bytes = 0;
    CHECK(m2_extract_audio_wav((const uint8_t *)aud, strlen(aud), (const uint8_t *)wav_out, strlen(wav_out), 16u * 1024u * 1024u, &sample_count, &actual_bytes, err, sizeof(err), &err_no) == 0);
    CHECK(sample_count > 0);
    CHECK(m2_extract_audio_wav((const uint8_t *)aud, strlen(aud), (const uint8_t *)wav_small, strlen(wav_small), 64u, &sample_count, &actual_bytes, err, sizeof(err), &err_no) == M2_ERR_AUDIO_LIMIT_EXCEEDED);
    CHECK(actual_bytes > 64u);

    // 5. Copy & reflink into assets (plus fault injection cleanup check).
    char proj[512];
    snprintf(proj, sizeof(proj), "%s/proj", tmp);
    (void)zonda_mkdir_utf8(proj, 0755u);
    uint8_t assets_dir[512] = { 0 };
    uint64_t assets_dir_len = 0;
    CHECK(m2_ensure_assets_dir((const uint8_t *)proj, strlen(proj), assets_dir, sizeof(assets_dir), &assets_dir_len, err, sizeof(err), &err_no) == 0);
    CHECK(assets_dir_len > 0);
    uint8_t out_name[256] = { 0 };
    uint64_t out_name_len = 0;
    uint32_t created = 0;
    CHECK(m2_sha256_file((const uint8_t *)img, strlen(img), hex, sizeof(hex), err, sizeof(err), &err_no) == 0);
    CHECK(m2_copy_into_assets((const uint8_t *)proj, strlen(proj), (const uint8_t *)img, strlen(img), (const uint8_t *)"quad.png", 8, 1, hex, 64, out_name, sizeof(out_name), &out_name_len, &created, err, sizeof(err), &err_no) == 0);
    CHECK(out_name_len > 0 && created == 1);
    // Repeat copy with same sha -> deduplicates (created == 0).
    CHECK(m2_copy_into_assets((const uint8_t *)proj, strlen(proj), (const uint8_t *)img, strlen(img), (const uint8_t *)"quad.png", 8, 1, hex, 64, out_name, sizeof(out_name), &out_name_len, &created, err, sizeof(err), &err_no) == 0);
    CHECK(created == 0);

    // Inject byte limit fault to verify error path frees & unlinks staging file without leaks.
    m2_test_set_fail_after_bytes(16);
    CHECK(m2_copy_into_assets((const uint8_t *)proj, strlen(proj), (const uint8_t *)vid, strlen(vid), (const uint8_t *)"fail.mp4", 8, 1, hex, 64, out_name, sizeof(out_name), &out_name_len, &created, err, sizeof(err), &err_no) != 0);
    m2_test_set_fail_after_bytes(-1);

    // 6. Concurrent probing under TSan.
    ProbeThreadArg args[4];
    zonda_thread_t threads[4];
    for (int i = 0; i < 4; i++) {
        args[i] = (ProbeThreadArg){ .vid = vid, .aud = aud, .rc = 1 };
        CHECK(zonda_thread_create(&threads[i], probe_worker, &args[i]) == 0);
    }
    for (int i = 0; i < 4; i++) {
        zonda_thread_join(threads[i]);
        CHECK(args[i].rc == 0);
    }

    (void)zonda_unlink_utf8(sym);
    printf("media_import_c_test: PASS\n");
    return 0;
}
