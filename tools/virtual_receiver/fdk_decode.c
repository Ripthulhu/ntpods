// SPDX-License-Identifier: MIT
#include <aacdecoder_lib.h>
#include <share.h>
#include <stdio.h>
#include <string.h>

__declspec(dllimport) int ntpods_fdk_pcm_bits(void);

enum { MAX_SAMPLES = 480 * 2, MAX_AU = 321, ZERO_FILL = 0xffff };

static int decode(FILE *input, HANDLE_AACDECODER decoder, unsigned length,
                  int channels, int has_history, float *out) {
    const int count = 480 * channels;
    // Mono inputs are microphone fixtures. Only stereo replay uses loss commands.
    if (channels == 1 && (length < 2 || length > 255)) return 0;
    // The receiver can write silence without asking the codec for a frame.
    if (length == ZERO_FILL) {
        memset(out, 0, count * sizeof(float));
        return 1;
    }

    unsigned char au[MAX_AU], *data = au;
    if (length) {
        unsigned remaining = length;
        if (length > MAX_AU || fread(au, 1, length, input) != length ||
            aacDecoder_Fill(decoder, &data, &length, &remaining) != AAC_DEC_OK || remaining)
            return 0;
    }

    INT_PCM pcm[MAX_SAMPLES];
    AAC_DECODER_ERROR error = aacDecoder_DecodeFrame(decoder, pcm, count,
                                                     length ? 0 : AACDEC_CONCEAL);
    // FDK returns AAC_DEC_UNKNOWN on concealment before its first access unit.
    if (!length && !has_history && error == AAC_DEC_UNKNOWN) {
        fprintf(stderr, "FDK has no prior audio to conceal. Using silence.\n");
        memset(out, 0, count * sizeof(float));
        return 1;
    }
    if (length ? error != AAC_DEC_OK : !IS_OUTPUT_VALID(error)) {
        fprintf(stderr, "FDK returned 0x%x.\n", (unsigned)error);
        return 0;
    }
    CStreamInfo *info = aacDecoder_GetStreamInfo(decoder);
    if (!info || info->sampleRate != 48000 || info->numChannels != channels || info->frameSize != 480)
        return 0;
    for (int i = 0; i < count; ++i) out[i] = (float)(pcm[i] / 2147483648.0);
    return 1;
}

int wmain(int argc, wchar_t **argv) {
    if (argc != 3) {
        fprintf(stderr, "Usage: fdk_decode encoded.bin decoded.f32\n");
        return 1;
    }
    FILE *input = _wfsopen(argv[1], L"rb", _SH_DENYWR), *output = NULL;
    HANDLE_AACDECODER decoder = NULL;
    unsigned frames = 0;
    int result = 1, has_history = 0;
    const unsigned char stereo[] = "NPELD001\xe0\x01\x04\x00\xf8\xe6\x50\x00";
    const unsigned char mono[] = "NPELD001\xe0\x01\x04\x00\xf8\xe6\x30\x00";
    unsigned char header[sizeof(stereo) - 1], *asc = header + 12;
    unsigned asc_size = 4;
    int channels;
    if (sizeof(INT_PCM) != 4 || ntpods_fdk_pcm_bits() != 32 || !input ||
        fread(header, 1, sizeof(header), input) != sizeof(header)) goto cleanup;
    if (!memcmp(header, stereo, sizeof(header))) channels = 2;
    else if (!memcmp(header, mono, sizeof(header))) channels = 1;
    else goto cleanup;
    decoder = aacDecoder_Open(TT_MP4_RAW, 1);
    if (!decoder || aacDecoder_ConfigRaw(decoder, &asc, &asc_size) != AAC_DEC_OK) goto cleanup;
    output = _wfopen(argv[2], L"wb");
    if (!output) goto cleanup;
    for (;;) {
        int lo = fgetc(input);
        if (lo == EOF) {
            if (!ferror(input)) result = 0;
            break;
        }
        int hi = fgetc(input);
        if (hi == EOF) break;
        unsigned length = (unsigned)(lo | hi << 8);
        float samples[MAX_SAMPLES];
        if (!decode(input, decoder, length, channels, has_history, samples) ||
            fwrite(samples, sizeof(float) * 480 * channels, 1, output) != 1) break;
        if (length && length != ZERO_FILL) has_history = 1;
        ++frames;
    }
cleanup:
    if (decoder) aacDecoder_Close(decoder);
    if (input) fclose(input);
    if (output && fclose(output)) result = 1;
    if (result) fprintf(stderr, "AAC-ELD decode failed after %u frames.\n", frames);
    return result;
}
