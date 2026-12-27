// Standalone C23 regression test for `apps/render_check/video_helper.c`
// (compiled with -fsanitize=address,undefined).
#include "video_helper.c"

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

// Builds a minimal 2-frame MKV video with explicit monotonic PTS.
static int write_mkv_video(const char *path) {
    AVFormatContext *octx = NULL;
    if (avformat_alloc_output_context2(&octx, NULL, "matroska", path) < 0 || !octx) return -1;
    const AVCodec *enc = avcodec_find_encoder(AV_CODEC_ID_MPEG2VIDEO);
    if (!enc) enc = avcodec_find_encoder(AV_CODEC_ID_MJPEG);
    if (!enc) { avformat_free_context(octx); return -2; }

    AVStream *st = avformat_new_stream(octx, NULL);
    AVCodecContext *ectx = avcodec_alloc_context3(enc);
    if (!st || !ectx) { avcodec_free_context(&ectx); avformat_free_context(octx); return -3; }

    ectx->width = 16;
    ectx->height = 16;
    ectx->time_base = (AVRational){1, 30};
    ectx->framerate = (AVRational){30, 1};
    ectx->pix_fmt = (enc->id == AV_CODEC_ID_MJPEG) ? AV_PIX_FMT_YUVJ420P : AV_PIX_FMT_YUV420P;
    if (avcodec_open2(ectx, enc, NULL) < 0) { avcodec_free_context(&ectx); avformat_free_context(octx); return -4; }
    if (avcodec_parameters_from_context(st->codecpar, ectx) < 0) { avcodec_free_context(&ectx); avformat_free_context(octx); return -5; }
    st->time_base = ectx->time_base;

    if (avio_open(&octx->pb, path, AVIO_FLAG_WRITE) < 0) { avcodec_free_context(&ectx); avformat_free_context(octx); return -6; }
    if (avformat_write_header(octx, NULL) < 0) { avio_closep(&octx->pb); avcodec_free_context(&ectx); avformat_free_context(octx); return -7; }

    AVFrame *f = av_frame_alloc();
    AVPacket *p = av_packet_alloc();
    f->format = ectx->pix_fmt;
    f->width = ectx->width;
    f->height = ectx->height;
    if (av_frame_get_buffer(f, 1) < 0) { av_frame_free(&f); av_packet_free(&p); avio_closep(&octx->pb); avcodec_free_context(&ectx); avformat_free_context(octx); return -8; }
    memset(f->data[0], 128, (size_t)f->linesize[0] * 16);
    memset(f->data[1], 128, (size_t)f->linesize[1] * 8);
    memset(f->data[2], 128, (size_t)f->linesize[2] * 8);

    for (int i = 0; i < 2; i++) {
        f->pts = i;
        if (avcodec_send_frame(ectx, f) == 0) {
            while (avcodec_receive_packet(ectx, p) == 0) {
                av_packet_rescale_ts(p, ectx->time_base, st->time_base);
                p->stream_index = st->index;
                av_interleaved_write_frame(octx, p);
                av_packet_unref(p);
            }
        }
    }
    avcodec_send_frame(ectx, NULL);
    while (avcodec_receive_packet(ectx, p) == 0) {
        av_packet_rescale_ts(p, ectx->time_base, st->time_base);
        p->stream_index = st->index;
        av_interleaved_write_frame(octx, p);
        av_packet_unref(p);
    }
    av_write_trailer(octx);
    av_packet_free(&p);
    av_frame_free(&f);
    avio_closep(&octx->pb);
    avcodec_free_context(&ectx);
    avformat_free_context(octx);
    return 0;
}

// Writes a minimal raw MJPEG file (containerless bitstream whose demuxer leaves
// st->start_time == AV_NOPTS_VALUE and ictx->start_time == AV_NOPTS_VALUE).
static int write_nopts_mjpeg(const char *path) {
    const AVCodec *enc = avcodec_find_encoder(AV_CODEC_ID_MJPEG);
    if (!enc) return -1;
    AVCodecContext *ectx = avcodec_alloc_context3(enc);
    if (!ectx) return -2;
    ectx->width = 16;
    ectx->height = 16;
    ectx->time_base = (AVRational){1, 30};
    ectx->pix_fmt = AV_PIX_FMT_YUVJ420P;
    if (avcodec_open2(ectx, enc, NULL) < 0) { avcodec_free_context(&ectx); return -3; }

    AVFrame *f = av_frame_alloc();
    AVPacket *p = av_packet_alloc();
    if (!f || !p) { av_frame_free(&f); av_packet_free(&p); avcodec_free_context(&ectx); return -4; }
    f->format = ectx->pix_fmt;
    f->width = ectx->width;
    f->height = ectx->height;
    if (av_frame_get_buffer(f, 1) < 0) { av_frame_free(&f); av_packet_free(&p); avcodec_free_context(&ectx); return -5; }
    memset(f->data[0], 140, (size_t)f->linesize[0] * 16);
    memset(f->data[1], 128, (size_t)f->linesize[1] * 8);
    memset(f->data[2], 128, (size_t)f->linesize[2] * 8);

    FILE *fp = fopen(path, "wb");
    if (!fp) { av_frame_free(&f); av_packet_free(&p); avcodec_free_context(&ectx); return -6; }

    for (int i = 0; i < 2; i++) {
        f->pts = AV_NOPTS_VALUE;
        if (avcodec_send_frame(ectx, f) == 0) {
            while (avcodec_receive_packet(ectx, p) == 0) {
                fwrite(p->data, 1, (size_t)p->size, fp);
                av_packet_unref(p);
            }
        }
    }
    avcodec_send_frame(ectx, NULL);
    while (avcodec_receive_packet(ectx, p) == 0) {
        fwrite(p->data, 1, (size_t)p->size, fp);
        av_packet_unref(p);
    }
    fclose(fp);
    av_frame_free(&f);
    av_packet_free(&p);
    avcodec_free_context(&ectx);
    return 0;
}

int main(void) {
    // 1. AV_NOPTS_VALUE, invalid time bases (including tb.num == 0), and overflow must be rejected.
    int64_t ticks = 12345;
    CHECK(!ts_to_ticks_checked(AV_NOPTS_VALUE, (AVRational){1, 30}, &ticks));
    CHECK(!ts_to_ticks_checked(AV_NOPTS_VALUE, (AVRational){1, 90000}, &ticks));
    CHECK(!ts_to_ticks_checked(10, (AVRational){0, 30}, &ticks));
    CHECK(!ts_to_ticks_checked(10, (AVRational){-1, 30}, &ticks));
    CHECK(!ts_to_ticks_checked(10, (AVRational){1, 0}, &ticks));
    CHECK(!ts_to_ticks_checked(INT64_MAX, (AVRational){1, 1}, &ticks));
    CHECK(ts_to_ticks_checked(30, (AVRational){1, 30}, &ticks) && ticks == TICKS_PER_SECOND);

    // 2. Frame with AV_NOPTS_VALUE for both best_effort_timestamp and pts must report no timestamp.
    AVFrame *nopts_frame = av_frame_alloc();
    CHECK(nopts_frame != NULL);
    nopts_frame->best_effort_timestamp = AV_NOPTS_VALUE;
    nopts_frame->pts = AV_NOPTS_VALUE;
    CHECK(!rcheck_frame_ticks(nopts_frame, (AVRational){1, 30}, 0, &ticks));
    av_frame_free(&nopts_frame);

    // 3. Failed YUV420P conversion (unsupported pixel formats where sws_getContext cannot convert
    //    and data[2] is NULL, or YUV420P with missing plane) must return an error instead of crashing.
    AVFrame *bad_frame = av_frame_alloc();
    CHECK(bad_frame != NULL);
    bad_frame->format = AV_PIX_FMT_NONE;
    bad_frame->width = 16;
    bad_frame->height = 16;
    bad_frame->data[0] = NULL;
    bad_frame->data[1] = NULL;
    bad_frame->data[2] = NULL;
    YuvDecodeOut out;
    memset(&out, 0, sizeof(out));
    uint8_t y_buf[16 * 16];
    uint8_t u_buf[8 * 8];
    uint8_t v_buf[8 * 8];
    int32_t rc = rcheck_copy_frame_yuv420p(
        bad_frame, AVCOL_SPC_BT709, AVCOL_RANGE_MPEG,
        &out, y_buf, sizeof(y_buf), u_buf, sizeof(u_buf), v_buf, sizeof(v_buf)
    );
    CHECK(rc < 0);

    bad_frame->format = AV_PIX_FMT_VAAPI;
    rc = rcheck_copy_frame_yuv420p(
        bad_frame, AVCOL_SPC_BT709, AVCOL_RANGE_MPEG,
        &out, y_buf, sizeof(y_buf), u_buf, sizeof(u_buf), v_buf, sizeof(v_buf)
    );
    CHECK(rc < 0);

    bad_frame->format = AV_PIX_FMT_YUV420P;
    rc = rcheck_copy_frame_yuv420p(
        bad_frame, AVCOL_SPC_BT709, AVCOL_RANGE_MPEG,
        &out, y_buf, sizeof(y_buf), u_buf, sizeof(u_buf), v_buf, sizeof(v_buf)
    );
    CHECK(rc < 0);

    // Undersized output buffer returns -8 cleanly.
    bad_frame->format = AV_PIX_FMT_RGB24;
    rc = rcheck_copy_frame_yuv420p(
        bad_frame, AVCOL_SPC_BT709, AVCOL_RANGE_MPEG,
        &out, y_buf, 4, u_buf, sizeof(u_buf), v_buf, sizeof(v_buf)
    );
    CHECK(rc == -8);
    av_frame_free(&bad_frame);

    // 4. Valid RGB24 frame converts cleanly to YUV420P.
    AVFrame *rgb = av_frame_alloc();
    CHECK(rgb != NULL);
    rgb->format = AV_PIX_FMT_RGB24;
    rgb->width = 16;
    rgb->height = 16;
    CHECK(av_frame_get_buffer(rgb, 1) == 0);
    memset(rgb->data[0], 200, (size_t)rgb->linesize[0] * 16);
    rc = rcheck_copy_frame_yuv420p(
        rgb, AVCOL_SPC_BT709, AVCOL_RANGE_MPEG,
        &out, y_buf, sizeof(y_buf), u_buf, sizeof(u_buf), v_buf, sizeof(v_buf)
    );
    CHECK(rc == 0);
    CHECK(out.width == 16 && out.height == 16);
    av_frame_free(&rgb);

    // 5. End-to-end decode works on a real MKV video with PTS.
    char tmpl[] = "/tmp/rcheck_vh_XXXXXX";
    char *dir = mkdtemp(tmpl);
    CHECK(dir != NULL);
    char vid[256];
    snprintf(vid, sizeof(vid), "%s/t.mkv", dir);
    CHECK(write_mkv_video(vid) == 0);
    rc = rcheck_decode_yuv420p_at(
        (const uint8_t *)vid, strlen(vid), 0,
        &out, y_buf, sizeof(y_buf), u_buf, sizeof(u_buf), v_buf, sizeof(v_buf)
    );
    CHECK(rc == 0 && out.width == 16 && out.height == 16);
    unlink(vid);

    // 6. End-to-end decode on a raw MJPEG stream where st->start_time == AV_NOPTS_VALUE and
    //    ictx->start_time == AV_NOPTS_VALUE (per-frame AV_NOPTS_VALUE is unit-tested in steps 1-2).
    char mjpeg[256];
    snprintf(mjpeg, sizeof(mjpeg), "%s/nopts.mjpeg", dir);
    CHECK(write_nopts_mjpeg(mjpeg) == 0);
    rc = rcheck_decode_yuv420p_at(
        (const uint8_t *)mjpeg, strlen(mjpeg), TICKS_PER_SECOND,
        &out, y_buf, sizeof(y_buf), u_buf, sizeof(u_buf), v_buf, sizeof(v_buf)
    );
    CHECK(rc == 0 && out.width == 16 && out.height == 16);
    unlink(mjpeg);
    rmdir(dir);

    printf("video_helper_c_test: PASS\n");
    return 0;
}
