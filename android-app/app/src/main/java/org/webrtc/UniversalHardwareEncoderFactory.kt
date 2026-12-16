package org.webrtc

import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.os.Build

/**
 * Hardware VideoEncoderFactory that accepts ALL hardware-accelerated Android encoders
 * (including Amlogic OMX.amlogic./c2.amlogic., Rockchip, MediaTek, Allwinner, Qualcomm, Exynos)
 * and prioritizes H.264 so low-power Android TV boxes stream smoothly at 30–60 FPS.
 * Also probes nominal 720p30/1080p60 capabilities and falls back across secondary hardware
 * encoders (and YUV ByteBuffer mode) if the primary encoder fails initEncode().
 */
class UniversalHardwareEncoderFactory(
    eglContext: EglBase.Context?,
) : VideoEncoderFactory {

    private val sharedContext: EglBase14.Context? = eglContext as? EglBase14.Context

    private data class CandidateCodec(
        val info: MediaCodecInfo,
        val caps: MediaCodecInfo.CodecCapabilities,
        val surfaceColor: Int?,
        val yuvColor: Int,
        val score: Int,
    )

    private fun scoreCandidate(
        info: MediaCodecInfo,
        caps: MediaCodecInfo.CodecCapabilities,
        surfaceColor: Int?,
    ): Int {
        var score = 0
        val vCaps = caps.videoCapabilities
        if (vCaps != null) {
            if (vCaps.isSizeSupported(1920, 1080) && vCaps.areSizeAndRateSupported(1920, 1080, 60.0)) {
                score += 40
            } else if (vCaps.isSizeSupported(1920, 1080)) {
                score += 25
            }
            if (vCaps.isSizeSupported(1280, 720) && vCaps.areSizeAndRateSupported(1280, 720, 30.0)) {
                score += 20
            } else if (vCaps.isSizeSupported(1280, 720)) {
                score += 10
            }
        }
        if (surfaceColor != null) score += 8
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            if (info.isHardwareAccelerated) score += 4
            if (!info.isAlias) score += 2
        }
        return score
    }

    private fun findHardwareCodecs(type: VideoCodecMimeType): List<CandidateCodec> {
        val list = try {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        } catch (_: Exception) {
            return emptyList()
        }
        val candidates = mutableListOf<CandidateCodec>()
        for (info in list) {
            if (!info.isEncoder) continue
            if (MediaCodecUtils.isSoftwareOnly(info)) continue
            if (!MediaCodecUtils.codecSupportsType(info, type)) continue
            val caps = try {
                info.getCapabilitiesForType(type.mimeType())
            } catch (_: Exception) {
                continue
            }
            val yuv = MediaCodecUtils.selectColorFormat(MediaCodecUtils.ENCODER_COLOR_FORMATS, caps)
                ?: continue
            val surface = MediaCodecUtils.selectColorFormat(MediaCodecUtils.TEXTURE_COLOR_FORMATS, caps)
            val score = scoreCandidate(info, caps, surface)
            candidates.add(CandidateCodec(info, caps, surface, yuv, score))
        }
        return candidates.sortedByDescending { it.score }
    }

    private fun isH264HighProfileSupported(caps: MediaCodecInfo.CodecCapabilities): Boolean {
        return caps.profileLevels?.any {
            it.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileHigh
        } == true
    }

    private fun buildEncoderInstance(
        candidate: CandidateCodec,
        type: VideoCodecMimeType,
        params: Map<String, String>,
        useSurface: Boolean,
    ): VideoEncoder {
        val bitrateAdjuster = if (candidate.info.name.startsWith("OMX.Exynos.", ignoreCase = true)) {
            DynamicBitrateAdjuster()
        } else {
            BaseBitrateAdjuster()
        }
        return HardwareVideoEncoder(
            MediaCodecWrapperFactoryImpl(),
            candidate.info.name,
            type,
            if (useSurface) candidate.surfaceColor else null,
            candidate.yuvColor,
            params,
            5,      // 5s periodic IDR reduces Wi-Fi IDR burst spikes while RTCP PLI recovers packet loss
            10_000, // 10s safety-net forced IDR for vendor drivers
            bitrateAdjuster,
            if (useSurface) sharedContext else null,
        )
    }

    override fun createEncoder(input: VideoCodecInfo): VideoEncoder? {
        val type = try {
            VideoCodecMimeType.valueOf(input.name.uppercase())
        } catch (_: Exception) {
            return null
        }
        val candidates = findHardwareCodecs(type)
        if (candidates.isEmpty()) return null

        val attempts = mutableListOf<() -> VideoEncoder?>()
        // First pass: try each candidate with Surface (if supported + sharedContext != null), else YUV
        for (c in candidates) {
            if (c.surfaceColor != null && sharedContext != null) {
                attempts.add {
                    try {
                        buildEncoderInstance(c, type, input.params, useSurface = true)
                    } catch (_: Exception) {
                        null
                    }
                }
            }
            attempts.add {
                try {
                    buildEncoderInstance(c, type, input.params, useSurface = false)
                } catch (_: Exception) {
                    null
                }
            }
        }
        return FallbackHardwareVideoEncoder(candidates.first().info.name, attempts)
    }

    override fun getSupportedCodecs(): Array<VideoCodecInfo> {
        val supported = mutableListOf<VideoCodecInfo>()
        // Prioritize H.264 Constrained Baseline (42e01f: 0 DPB reorder delay) before High Profile
        val orderedTypes = listOf(
            VideoCodecMimeType.H264,
            VideoCodecMimeType.VP8,
            VideoCodecMimeType.VP9,
        )
        for (type in orderedTypes) {
            val candidates = findHardwareCodecs(type)
            if (candidates.isEmpty()) continue
            if (type == VideoCodecMimeType.H264) {
                supported.add(
                    VideoCodecInfo(
                        type.name,
                        MediaCodecUtils.getCodecProperties(type, false),
                    ),
                )
                val supportsHigh = candidates.any {
                    try {
                        isH264HighProfileSupported(it.caps)
                    } catch (_: Exception) {
                        false
                    }
                }
                if (supportsHigh) {
                    supported.add(
                        VideoCodecInfo(
                            type.name,
                            MediaCodecUtils.getCodecProperties(type, true),
                        ),
                    )
                }
            } else {
                supported.add(
                    VideoCodecInfo(
                        type.name,
                        MediaCodecUtils.getCodecProperties(type, false),
                    ),
                )
            }
        }
        return supported.toTypedArray()
    }
}

private class FallbackHardwareVideoEncoder(
    private val primaryName: String,
    private val attempts: List<() -> VideoEncoder?>,
) : VideoEncoder {

    @Volatile
    private var activeEncoder: VideoEncoder? = null

    override fun isHardwareEncoder(): Boolean = activeEncoder?.isHardwareEncoder ?: true

    override fun createNativeVideoEncoder(): Long = 0L

    override fun initEncode(
        settings: VideoEncoder.Settings,
        callback: VideoEncoder.Callback,
    ): VideoCodecStatus {
        activeEncoder?.let {
            try {
                it.release()
            } catch (_: Exception) {
            }
            activeEncoder = null
        }

        var lastStatus = VideoCodecStatus.FALLBACK_SOFTWARE
        for (factory in attempts) {
            val enc = factory() ?: continue
            val status = try {
                enc.initEncode(settings, callback)
            } catch (_: Exception) {
                VideoCodecStatus.ERROR
            }
            if (status == VideoCodecStatus.OK) {
                activeEncoder = enc
                return VideoCodecStatus.OK
            }
            lastStatus = status
            try {
                enc.release()
            } catch (_: Exception) {
            }
        }
        return lastStatus
    }

    override fun release(): VideoCodecStatus {
        val enc = activeEncoder ?: return VideoCodecStatus.OK
        activeEncoder = null
        return try {
            enc.release()
        } catch (_: Exception) {
            VideoCodecStatus.ERROR
        }
    }

    override fun encode(frame: VideoFrame, info: VideoEncoder.EncodeInfo): VideoCodecStatus {
        val enc = activeEncoder ?: return VideoCodecStatus.UNINITIALIZED
        return enc.encode(frame, info)
    }

    override fun setRateAllocation(
        allocation: VideoEncoder.BitrateAllocation,
        framerate: Int,
    ): VideoCodecStatus {
        val enc = activeEncoder ?: return VideoCodecStatus.UNINITIALIZED
        return enc.setRateAllocation(allocation, framerate)
    }

    override fun setRates(rcParameters: VideoEncoder.RateControlParameters): VideoCodecStatus {
        val enc = activeEncoder ?: return VideoCodecStatus.UNINITIALIZED
        return enc.setRates(rcParameters)
    }

    override fun getScalingSettings(): VideoEncoder.ScalingSettings {
        return activeEncoder?.scalingSettings ?: VideoEncoder.ScalingSettings.OFF
    }

    override fun getResolutionBitrateLimits(): Array<VideoEncoder.ResolutionBitrateLimits> {
        return activeEncoder?.resolutionBitrateLimits ?: emptyArray()
    }

    override fun getImplementationName(): String {
        return activeEncoder?.implementationName ?: primaryName
    }

    override fun getEncoderInfo(): VideoEncoder.EncoderInfo {
        return activeEncoder?.encoderInfo ?: super.getEncoderInfo()
    }
}

fun createUniversalVideoEncoderFactory(eglContext: EglBase.Context?): VideoEncoderFactory {
    return DefaultVideoEncoderFactory(UniversalHardwareEncoderFactory(eglContext))
}

/**
 * Returns a compact single-line summary of detected hardware/software H.264/VP8/VP9
 * encoders and decoders on the device, e.g.
 * "enc=[c2.mtk.avc.encoder(hw)] dec=[c2.mtk.avc.decoder(hw),c2.android.avc.decoder(sw)]".
 * Catches all exceptions safely so it can never crash.
 */
fun describeAvailableVideoCodecs(): String {
    return try {
        val codecInfos = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        val targetTypes = listOf(
            VideoCodecMimeType.H264,
            VideoCodecMimeType.VP8,
            VideoCodecMimeType.VP9,
        )

        fun collect(isEncoder: Boolean): String {
            val hwEntries = LinkedHashSet<String>()
            val swEntries = LinkedHashSet<String>()
            for (type in targetTypes) {
                for (info in codecInfos) {
                    try {
                        if (info.isEncoder != isEncoder) continue
                        val rawName = info.name
                        if (rawName.endsWith(".secure", ignoreCase = true)) continue
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && info.isAlias) continue
                        if (!MediaCodecUtils.codecSupportsType(info, type)) continue
                        val cleanName = rawName.replace('\n', ' ').replace('\r', ' ').trim()
                        if (cleanName.isEmpty()) continue
                        if (MediaCodecUtils.isSoftwareOnly(info)) {
                            swEntries.add("$cleanName(sw)")
                        } else {
                            hwEntries.add("$cleanName(hw)")
                        }
                    } catch (_: Throwable) {
                    }
                }
            }
            val combined = ArrayList<String>(hwEntries.size + swEntries.size)
            combined.addAll(hwEntries)
            combined.addAll(swEntries)
            val maxItems = 12
            return if (combined.size > maxItems) {
                combined.take(maxItems).joinToString(",") + ",+${combined.size - maxItems}"
            } else {
                combined.joinToString(",")
            }
        }

        "enc=[${collect(isEncoder = true)}] dec=[${collect(isEncoder = false)}]"
    } catch (t: Throwable) {
        "enc=[] dec=[] (err=${t.javaClass.simpleName})"
    }
}
