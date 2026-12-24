// The one way to open a media file with FFmpeg: a test fails when C code calls avformat_open_input
// itself. FFmpeg goes by a file's contents, not its name, so a playlist called clip.mp4 is a playlist
// to it, and the files that a playlist names are opened and shown.
#pragma once
#include <libavformat/avformat.h>
#include <libavutil/dict.h>
#include <libavutil/error.h>
#include <stdio.h>

// The formats that Zonda opens, by FFmpeg's names. Each keeps all its media in the one file. Before
// adding one, make sure that its demuxer opens no other file: concat, hls, dash, imf, image2, vobsub,
// mlv and sdp do. mov can, but only with its option enable_drefs, which is off.
#define MEDIA_OPEN_FORMATS \
    "mov,matroska,avi,asf,flv,mpeg,mpegts,mxf," \
    "ogg,wav,w64,aiff,caf,mp3,aac,flac,ac3,eac3,amr,ape,wv"

// Opens the file at `path` and reads what streams it has. A file of another format is refused before
// anything that it names is opened. Negative: `*out` is NULL, and `err` says why, unless `err_cap` is 0.
static inline int media_open(AVFormatContext **out, const char *path, char *err, size_t err_cap) {
    *out = NULL;
    AVDictionary *options = NULL;
    int r = av_dict_set(&options, "format_whitelist", MEDIA_OPEN_FORMATS, 0);
    if (r >= 0) r = av_dict_set(&options, "protocol_whitelist", "file", 0);
    if (r >= 0) r = avformat_open_input(out, path, NULL, &options);
    av_dict_free(&options);
    if (r == AVERROR(EINVAL)) { // what FFmpeg returns for a format that is not on the list
        snprintf(err, err_cap, "not a video or audio format that Zonda can open");
        return r;
    }
    if (r >= 0) r = avformat_find_stream_info(*out, NULL);
    if (r < 0) {
        if (err_cap > 0) av_strerror(r, err, err_cap);
        avformat_close_input(out);
    }
    return r;
}
