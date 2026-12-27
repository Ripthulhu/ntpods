// Third-Party Modified Version of the Fraunhofer FDK AAC Codec Library for Android.
// NTPods, 2026-12-26. Stereo masking adapted from LibrePods (MIT, 2026
// LibrePods contributors), including the AirPods Dongle 8 kHz and gain rules.
#pragma once

#include "psy_data.h"
#include "qc_data.h"

// FDK stores log2(power)/64. The shared scale can erase the linear masking
// thresholds of one channel while its log spectrum still contains a tone.
static inline FIXP_DBL ntpodsStereoFloor(const PSY_DATA *channel,
                                         const PSY_DATA *partner,
                                         const INT *offset,
                                         FIXP_DBL *minSnrLd) {
    const FIXP_DBL ordinary = FL2FXCONST_DBL(-33.0f / 64);
    const FIXP_DBL sparse = FL2FXCONST_DBL(-45.0f / 64);
    const INT bands = channel->sfbActive;
    if (bands != partner->sfbActive) return ordinary;

    INT peakBand = 0, partnerBands = 0;
    FIXP_DBL peak = MINVAL_DBL;
    for (INT i = 0; i < bands; ++i) {
        if (channel->sfbThreshold.Long[i]) return ordinary;
        if (channel->sfbEnergyLdData.Long[i] > peak) {
            peak = channel->sfbEnergyLdData.Long[i];
            peakBand = i;
        }
        partnerBands += partner->sfbEnergyLdData.Long[i] > FL2FXCONST_DBL(-24.0f / 64);
    }
    if (!partnerBands || peak <= sparse) return ordinary;

    // Spending bits on diffuse noise can degrade the louder channel.
    const FIXP_DBL cutoff = peak - FL2FXCONST_DBL(10.0f / 64);
    INT occupied = 0;
    for (INT i = 0; i < bands; ++i)
        occupied += channel->sfbEnergyLdData.Long[i] > cutoff;
    if (2 * occupied >= bands) return ordinary;
    if (2 * partnerBands < bands) return sparse;

    // At 48 kHz with 480 samples each spectral line spans 50 Hz.
    // A peak on a band edge can put its strongest line on either side.
    // Protect the peak and immediate neighbors within 1/128 of its power
    // before FDK distributes bits, so level steps survive quantization.
    if (offset[peakBand] * 50 < 8000 && peak <= FL2FXCONST_DBL(-28.0f / 64)) {
        const FIXP_DBL limit = peak - FL2FXCONST_DBL(7.0f / 64);
        for (INT i = fixMax(0, peakBand - 1); i <= fixMin(bands - 1, peakBand + 1); ++i) {
            if (channel->sfbEnergyLdData.Long[i] >= limit)
                minSnrLd[i] = fixMin(minSnrLd[i], FL2FXCONST_DBL(-8.0f / 64));
        }
        return FL2FXCONST_DBL(-41.0f / 64);
    }
    return ordinary;
}

// After quantization a lone +/-1 can overshoot the original tone. Adjust
// only its eight-bit gain, leaving section sizes and bit allocation intact.
static inline void ntpodsLimitQuietGain(const PSY_OUT_CHANNEL *psy, QC_OUT_CHANNEL *qc) {
    if (qc->sectionData.noiseNrgBits) return;
    INT band = -1;
    FIXP_DBL runnerUp = MINVAL_DBL;
    for (INT i = 0; i < psy->maxSfbPerGroup; ++i) {
        if (qc->sfbEnergy[i] || psy->isBook[i]) return;
        if (qc->maxValueInSfb[i]) {
            if (band >= 0 || qc->maxValueInSfb[i] != 1) return;
            band = i;
        } else {
            runnerUp = fixMax(runnerUp, qc->sfbEnergyLdData[i]);
        }
    }
    if (band < 0) return;
    const FIXP_DBL energy = qc->sfbEnergyLdData[band];
    if (energy <= FL2FXCONST_DBL(-45.0f / 64) || energy >= 0 ||
        runnerUp > energy - FL2FXCONST_DBL(1.0f / 64)) return;
    INT lines = 0;
    for (INT i = psy->sfbOffsets[band]; i < psy->sfbOffsets[band + 1]; ++i)
        lines += qc->quantSpec[i] != 0;
    if (lines != 1) return;

    // A unit coefficient reconstructs power 2^((globalGain - scf)/2).
    const INT gain = ((energy + (1 << 23)) >> 24) + qc->scf[band];
    if (qc->globalGain <= gain + 1) return;
    const INT encoded = gain - qc->scf[qc->sectionData.firstScf] +
                        100 - 4 * (LOG_NORM_PCM - psy->mdctScale);
    if ((UINT)encoded <= 255) qc->globalGain = gain;
}
