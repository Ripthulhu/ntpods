// SPDX-License-Identifier: MIT
#include <aacenc_lib.h>
#include <fcntl.h>
#include <io.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

__declspec(dllimport) int ntpods_fdk_pcm_bits(void);

int main(void) {
    HANDLE_AACENCODER encoder = NULL;
    AACENC_InfoStruct info = {0};
    const unsigned char header[] = "NPELD001\xe0\x01\x04\x00\xf8\xe6\x30\x00";
    const struct { AACENC_PARAM key; UINT value; } params[] = {
        {AACENC_AOT, AOT_ER_AAC_ELD}, {AACENC_SAMPLERATE, 48000}, {AACENC_CHANNELMODE, MODE_1},
        {AACENC_GRANULE_LENGTH, 480}, {AACENC_SBR_MODE, 0}, {AACENC_TRANSMUX, TT_MP4_RAW},
        {AACENC_BITRATE, 64000}, {AACENC_PEAK_BITRATE, 64000}, {AACENC_AFTERBURNER, 1}
    };
    int result = 1;
    if (sizeof(INT_PCM) != 4 || ntpods_fdk_pcm_bits() != 32 ||
        _setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0 ||
        aacEncOpen(&encoder, 1, 1) != AACENC_OK) goto cleanup;
    for (size_t i = 0; i < sizeof(params) / sizeof(*params); ++i)
        if (aacEncoder_SetParam(encoder, params[i].key, params[i].value) != AACENC_OK) goto cleanup;
    if (aacEncEncode(encoder, NULL, NULL, NULL, NULL) != AACENC_OK ||
        aacEncInfo(encoder, &info) != AACENC_OK || info.frameLength != 480 ||
        info.inputChannels != 1 || info.confSize != 4 || memcmp(info.confBuf, header + 12, 4) ||
        fwrite(header, 1, 16, stdout) != 16) goto cleanup;

    int16_t samples[480];
    INT_PCM pcm[480];
    unsigned char au[1024];
    void *src = pcm, *dst = au;
    int in_id = IN_AUDIO_DATA, in_bytes = sizeof(pcm), in_unit = sizeof(INT_PCM);
    int out_id = OUT_BITSTREAM_DATA, out_bytes = sizeof(au), out_unit = 1;
    AACENC_BufDesc input = {1, &src, &in_id, &in_bytes, &in_unit};
    AACENC_BufDesc output = {1, &dst, &out_id, &out_bytes, &out_unit};
    // Keep exactly one AU per source block, without a trailing encoder drain.
    for (size_t frames = 0;; ++frames) {
        size_t n = fread(samples, 1, sizeof(samples), stdin);
        if (!n && frames && feof(stdin) && !ferror(stdin)) {
            result = fflush(stdout) != 0;
            break;
        }
        if (n != sizeof(samples)) break;
        for (int i = 0; i < 480; ++i) pcm[i] = (INT_PCM)samples[i] * 65536;
        AACENC_InArgs in = {480, 0};
        AACENC_OutArgs out = {0};
        if (aacEncEncode(encoder, &input, &output, &in, &out) != AACENC_OK ||
            out.numInSamples != 480 || out.numOutBytes < 2 || out.numOutBytes > 255) break;
        uint16_t length = (uint16_t)out.numOutBytes;
        if (fwrite(&length, sizeof(length), 1, stdout) != 1 ||
            fwrite(au, 1, length, stdout) != length) break;
    }
cleanup:
    if (encoder) aacEncClose(&encoder);
    if (result) fprintf(stderr, "Mono AAC-ELD encoding failed.\n");
    return result;
}
