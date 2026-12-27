// The one way to open a media file with FFmpeg: a test fails when C code calls avformat_open_input
// itself. FFmpeg goes by a file's contents, not its name, so a playlist called clip.mp4 is a playlist
// to it, and the files that a playlist names are opened and shown.
#pragma once
#include "../platform_compat.h"
#include <libavformat/avformat.h>
#include <libavutil/avstring.h>
#include <libavutil/dict.h>
#include <libavutil/error.h>
#include <libavutil/mem.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// The formats that Zonda opens, by FFmpeg's names: all that hold video, sound or a picture and keep it
// in the one file. mov can name other files, but opens them only with its option enable_drefs, which is
// off. srt and ass are here for the subtitles inside an AVI: FFmpeg opens those with this same list, and
// when they are not on it, it loses the memory of every packet. media_open refuses a file of its own.
//
// Before adding a format, make sure in FFmpeg's source that its demuxer opens no other file. The formats
// left out are in media_import/media_open_tests.blood, with the reason.
#define MEDIA_OPEN_FORMATS \
    "mov,matroska,avi,asf,flv,mpeg,mpegts,mxf,ogg,wav,w64,aiff,caf,mp3,aac,flac,ac3,eac3,amr,ape," \
    "wv," \
    "3dostr,4xm,aa,aax,ac4,ace,acm,act,adf,adp,ads,adx,aea,afc,aix,alaw,alias_pix,alp,amrnb,amrwb," \
    "anm,apac,apc,apm,apng,aptx,aptx_hd,apv,argo_asf,argo_brp,argo_cvg,asf_o,ast,astc,au,av1,avr,avs," \
    "avs2,avs3,bethsoftvid,bfi,bfstm,bin,bink,binka,bit,bmv,boa,bonk,brender_pix,brstm,c93," \
    "cavsvideo,cdg,cdxl,cine,codec2,daud,dcstr,derf,dfa,dfpwm,dhav,dirac,dnxhd,dsf,dsicin,dss,dts," \
    "dtshd,dv,dxa,ea,ea_cdata,epaf,evc,film_cpk,filmstrip,fits,flic,frm,fsb,fwse,g722,g723_1,g728," \
    "g729,gdv,genh,gif,gsm,gxf,h261,h263,h264,hca,hcom,hevc,hnm,hxvs,iamf,ico,idcin,idf,iff,ifv," \
    "ilbc,ingenient,ipmovie,ipu,ircam,iss,iv8,ivf,ivr,jpeg_mpf,jpegxl_anim,jv,ktx,kux,kvag,laf,lc3,libgme," \
    "libopenmpt,live_flv,lmlm4,loas,luodat,lvf,lxf,m4v,mca,mgsts,mjpeg,mjpeg_2000,mlp,mm,mmf," \
    "mods,moflex,mpc,mpc8,mpegvideo,mpjpeg,msf,msnwctcp,msp,mtaf,mtv,mulaw,musx,mv,mvi,mvr,mxg,nc,nistsphere,nsp,nsv," \
    "nut,nuv,obu,oma,osq,paf,pdv,pmp,pp_bnk,psxstr,pva,pvf,qcp,qoa,r3d,redspark,rka,rl2,rm,roq," \
    "rpl,rsd,rso,s16le,s337m,s8,sbc,sbg,scd,sdns,sdr2,sds,sdx,ser,sga,shn,siff,simbiosis_imx,sln," \
    "smjpeg,smk,smush,sol,sox,spdif,svag,svs,swf,tak,thp,tiertexseq,tmv,truehd,tta,tty,txd,ty," \
    "u16le,u8,usm,vag,vc1,vc1test,vividas,vivo,vmd,voc,vpk,vqf,vvc,wady,wavarc,wc3movie,webp_anim," \
    "wsaud,wsd,wsvqa,wtv,wve,xa,xbin,xmd,xmv,xvag,xwma,yop,yuv4mpegpipe," \
    "bmp_pipe,cri_pipe,dds_pipe,dpx_pipe,exr_pipe,gem_pipe,gif_pipe,hdr_pipe,j2k_pipe,jpeg_pipe," \
    "jpegls_pipe,jpegxl_pipe,jpegxs_pipe,pam_pipe,pbm_pipe,pcx_pipe,pfm_pipe,pgm_pipe,pgmyuv_pipe," \
    "pgx_pipe,phm_pipe,photocd_pipe,pictor_pipe,png_pipe,ppm_pipe,psd_pipe,qdraw_pipe,qoi_pipe," \
    "rw2_pipe,sgi_pipe,sunrast_pipe,svg_pipe,tiff_pipe,vbn_pipe,webp_pipe,xbm_pipe,xpm_pipe,xwd_pipe," \
    "srt,ass"

// The format of a picture that FFmpeg would open with image2, going by its contents alone, or NULL. image2
// takes a file for its name when FFmpeg is not sure of the contents, or when the name has a pattern such as
// %03d or {1}. It is not on the list, because it opens the other files that fit the pattern.
static inline const AVInputFormat *media_open_picture(const char *path) {
    unsigned char nothing[1 + AVPROBE_PADDING_SIZE] = { 0 };
    const AVInputFormat *f = av_probe_input_format(&(AVProbeData){ .filename = path, .buf = nothing, .buf_size = 1 }, 1);
    if (!f || strcmp(f->name, "image2") != 0) return NULL;
    f = NULL;
    AVIOContext *in = NULL;
    AVDictionary *options = NULL;
    int r = av_dict_set(&options, "protocol_whitelist", "file", 0);
    if (r >= 0) r = avio_open2(&in, path, AVIO_FLAG_READ, NULL, &options);
    if (r >= 0) av_probe_input_buffer2(in, &f, NULL, NULL, 0, 0);
    avio_closep(&in);
    av_dict_free(&options);
    return f;
}

// Opens the file at `path` as `format`, or as what FFmpeg makes of it when that is NULL.
// When `interrupt_cb` is non-NULL, attaches it to `*out` before opening so slow opens/reads can abort.
static inline int media_open_as(
    AVFormatContext **out, const char *path, const AVInputFormat *format, const AVIOInterruptCB *interrupt_cb
) {
    AVDictionary *options = NULL;
    int r = av_dict_set(&options, "format_whitelist", MEDIA_OPEN_FORMATS, 0);
    if (r >= 0) r = av_dict_set(&options, "protocol_whitelist", "file", 0);
    if (r >= 0 && interrupt_cb) {
        *out = avformat_alloc_context();
        if (!*out) r = AVERROR(ENOMEM);
        else (*out)->interrupt_callback = *interrupt_cb;
    }
    if (r >= 0) r = avformat_open_input(out, path, format, &options);
    av_dict_free(&options);
    return r;
}

// Opens the file at `path` and reads what streams it has, enforcing an optional per-stream
// `max_pixels` decoder limit (0 = FFmpeg default) and optional `AVIOInterruptCB` during open/probe.
// A file of another format is refused before anything that it names is opened, and a named pipe before
// it can block. Negative: `*out` is NULL, and `err` says why, unless `err_cap` is 0.
static inline int media_open_bounded(
    AVFormatContext **out, const char *path, uint64_t max_pixels,
    const AVIOInterruptCB *interrupt_cb, char *err, size_t err_cap
) {
    *out = NULL;
    zonda_file_id st;
    bool there = zonda_stat_utf8(path, &st) == 0;
    int lost = there && zonda_access_readable_utf8(path) == 0 ? 0 : errno;
    bool other = there && !st.is_reg;
    int r = other ? AVERROR(EINVAL) : media_open_as(out, path, NULL, interrupt_cb);
    // EINVAL is what FFmpeg returns for a format that is not on the list.
    const AVInputFormat *picture = r == AVERROR(EINVAL) && !other ? media_open_picture(path) : NULL;
    if (picture) r = media_open_as(out, path, picture, interrupt_cb);
    // nope{1}.png is image2's to FFmpeg, whether it can be read or not.
    if (r == AVERROR(EINVAL) && !other && (lost == ENOENT || lost == ENOTDIR || lost == EACCES)) r = AVERROR(lost);
    if (r >= 0 && av_match_name((*out)->iformat->name, "srt,ass")) r = AVERROR(EINVAL);
    if (r >= 0) {
        // Dynamic-stream demuxers (e.g. flv) start with nb_streams == 0 until the first container
        // tags are read. Demux a few packets without decoding so streams exist before passing
        // per-stream `max_pixels` to avformat_find_stream_info, then rewind to the start.
        if (max_pixels > 0 && (*out)->nb_streams == 0) {
            AVPacket *probe_pkt = av_packet_alloc();
            for (int i = 0; i < 16 && probe_pkt; i++) {
                if (av_read_frame(*out, probe_pkt) < 0) break;
                av_packet_unref(probe_pkt);
                if ((*out)->nb_streams >= 2) break;
            }
            av_packet_free(&probe_pkt);
            if ((*out)->nb_streams > 0) {
                (void)avformat_seek_file(*out, -1, INT64_MIN, 0, 0, 0);
            }
        }
        unsigned nb = (*out)->nb_streams;
        if (max_pixels > 0 && nb > 0) {
            AVDictionary **stream_opts = calloc(nb, sizeof(*stream_opts));
            char px_str[32];
            snprintf(px_str, sizeof(px_str), "%llu", (unsigned long long)max_pixels);
            if (!stream_opts) {
                r = AVERROR(ENOMEM);
            } else {
                for (unsigned i = 0; i < nb && r >= 0; i++) {
                    if (av_dict_set(&stream_opts[i], "max_pixels", px_str, 0) < 0) r = AVERROR(ENOMEM);
                }
                if (r >= 0) r = avformat_find_stream_info(*out, stream_opts);
                for (unsigned i = 0; i < nb; i++) av_dict_free(&stream_opts[i]);
                free(stream_opts);
            }
        } else {
            r = avformat_find_stream_info(*out, NULL);
        }
    }
    if (r >= 0) return r;
    avformat_close_input(out);
    if (r == AVERROR(EINVAL) || r == AVERROR_INVALIDDATA) {
        if (err && err_cap > 0) snprintf(err, err_cap, "not a video or audio file that Zonda can open");
    } else if (err && err_cap > 0) {
        av_strerror(r, err, err_cap);
    }
    return r;
}

typedef struct MediaOpenMemState {
    const uint8_t *data;
    size_t len;
    size_t pos;
} MediaOpenMemState;

static inline int media_open_mem_read(void *opaque, uint8_t *buf, int buf_size) {
    MediaOpenMemState *s = (MediaOpenMemState *)opaque;
    if (!s || buf_size <= 0) return AVERROR(EINVAL);
    if (s->pos >= s->len) return AVERROR_EOF;
    size_t rem = s->len - s->pos;
    size_t n = (size_t)buf_size < rem ? (size_t)buf_size : rem;
    memcpy(buf, s->data + s->pos, n);
    s->pos += n;
    return (int)n;
}

static inline int64_t media_open_mem_seek(void *opaque, int64_t offset, int whence) {
    MediaOpenMemState *s = (MediaOpenMemState *)opaque;
    if (!s) return AVERROR(EINVAL);
    if (whence == AVSEEK_SIZE) {
        return s->len <= (size_t)INT64_MAX ? (int64_t)s->len : AVERROR(EOVERFLOW);
    }
    int64_t base = 0;
    int w = whence & ~AVSEEK_FORCE;
    if (w == SEEK_SET) {
        base = 0;
    } else if (w == SEEK_CUR) {
        if (s->pos > (size_t)INT64_MAX) return AVERROR(EOVERFLOW);
        base = (int64_t)s->pos;
    } else if (w == SEEK_END) {
        if (s->len > (size_t)INT64_MAX) return AVERROR(EOVERFLOW);
        base = (int64_t)s->len;
    } else {
        return AVERROR(EINVAL);
    }
    if ((offset > 0 && base > INT64_MAX - offset) || (offset < 0 && base < INT64_MIN - offset)) {
        return AVERROR(EOVERFLOW);
    }
    int64_t next = base + offset;
    if (next < 0 || (uint64_t)next > (uint64_t)s->len) return AVERROR(EINVAL);
    s->pos = (size_t)next;
    return next;
}

// Closes an AVFormatContext opened with `media_open_mem` (or `media_open`), freeing custom AVIO
// state and buffer when `AVFMT_FLAG_CUSTOM_IO` is set.
static inline void media_close_mem(AVFormatContext **ctx) {
    if (!ctx || !*ctx) return;
    AVIOContext *pb = ((*ctx)->flags & AVFMT_FLAG_CUSTOM_IO) ? (*ctx)->pb : NULL;
    avformat_close_input(ctx);
    if (pb) {
        av_freep(&pb->opaque);
        av_freep(&pb->buffer);
        avio_context_free(&pb);
    }
}

// Opens an in-memory media buffer (`data[0..len]`) through `avio_alloc_context` with the exact
// `MEDIA_OPEN_FORMATS` whitelist (no disk or memfd required). `data` must outlive `*out`.
// Close `*out` with `media_close_mem(out)`.
static inline int media_open_mem(
    AVFormatContext **out, const uint8_t *data, size_t len, char *err, size_t err_cap
) {
    *out = NULL;
    if (!data || len == 0) {
        if (err && err_cap > 0) snprintf(err, err_cap, "not a video or audio file that Zonda can open");
        return AVERROR(EINVAL);
    }

    MediaOpenMemState *state = (MediaOpenMemState *)av_mallocz(sizeof(*state));
    uint8_t *io_buf = (uint8_t *)av_malloc(32768);
    if (!state || !io_buf) {
        av_free(state);
        av_free(io_buf);
        if (err && err_cap > 0) av_strerror(AVERROR(ENOMEM), err, err_cap);
        return AVERROR(ENOMEM);
    }
    state->data = data;
    state->len = len;
    state->pos = 0;

    AVIOContext *avio = avio_alloc_context(
        io_buf, 32768, 0, state, media_open_mem_read, NULL, media_open_mem_seek
    );
    if (!avio) {
        av_free(state);
        av_free(io_buf);
        if (err && err_cap > 0) av_strerror(AVERROR(ENOMEM), err, err_cap);
        return AVERROR(ENOMEM);
    }

    AVFormatContext *fmt = avformat_alloc_context();
    if (!fmt) {
        av_freep(&avio->opaque);
        av_freep(&avio->buffer);
        avio_context_free(&avio);
        if (err && err_cap > 0) av_strerror(AVERROR(ENOMEM), err, err_cap);
        return AVERROR(ENOMEM);
    }
    fmt->pb = avio;
    fmt->flags |= AVFMT_FLAG_CUSTOM_IO;

    AVDictionary *options = NULL;
    int r = av_dict_set(&options, "format_whitelist", MEDIA_OPEN_FORMATS, 0);
    if (r >= 0) r = av_dict_set(&options, "protocol_whitelist", "none", 0);
    if (r >= 0) r = avformat_open_input(&fmt, NULL, NULL, &options);
    av_dict_free(&options);
    if (r >= 0 && av_match_name(fmt->iformat->name, "srt,ass")) r = AVERROR(EINVAL);
    if (r >= 0) r = avformat_find_stream_info(fmt, NULL);
    if (r >= 0) {
        *out = fmt;
        return r;
    }

    // `avformat_open_input` frees `fmt` on error (setting it to NULL) without freeing custom `avio`.
    if (fmt) {
        avformat_close_input(&fmt);
    }
    av_freep(&avio->opaque);
    av_freep(&avio->buffer);
    avio_context_free(&avio);

    if (r == AVERROR(EINVAL) || r == AVERROR_INVALIDDATA) {
        if (err && err_cap > 0) snprintf(err, err_cap, "not a video or audio file that Zonda can open");
    } else if (err && err_cap > 0) {
        av_strerror(r, err, err_cap);
    }
    return r;
}

static inline int media_open(AVFormatContext **out, const char *path, char *err, size_t err_cap) {
    return media_open_bounded(out, path, 0, NULL, err, err_cap);
}
