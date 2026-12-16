package org.webrtc

import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.os.Build
import java.util.Locale

/**
 * Hardware + resilient fallback VideoDecoderFactory that accepts ALL hardware-accelerated
 * Android MediaCodec decoders (including Amlogic OMX.amlogic./c2.amlogic., MediaTek
 * OMX.MTK./c2.mtk., Rockchip OMX.rk./c2.rk., Allwinner, HiSilicon, Qualcomm, Exynos)
 * rather than stock WebRTC's narrow vendor whitelist.
 *
 * Advertises both H.264 Constrained Baseline (42e01f) and H.264 High (640c1f) whenever any
 * hardware or platform-software H.264 decoder exists, plus VP8/VP9 (deduplicated), and wraps
 * decoding in a resilient fallback chain:
 *   HW Surface -> HW YUV ByteBuffer -> PlatformSoftwareVideoDecoderFactory -> SoftwareVideoDecoderFactory.
 */
class UniversalHardwareDecoderFactory(
    eglContext: EglBase.Context?,
) : VideoDecoderFactory {

    private val sharedContext: EglBase.Context? = eglContext
    private val platformSoftwareSurfaceFactory: PlatformSoftwareVideoDecoderFactory? =
        if (sharedContext != null) PlatformSoftwareVideoDecoderFactory(sharedContext) else null
    private val platformSoftwareYuvFactory = PlatformSoftwareVideoDecoderFactory(null)
    private val softwareVideoDecoderFactory: SoftwareVideoDecoderFactory? = try {
        SoftwareVideoDecoderFactory()
    } catch (_: Throwable) {
        null
    }

    private data class CandidateDecoder(
        val info: MediaCodecInfo,
        val surfaceColor: Int?,
        val yuvColor: Int?,
        val score: Int,
    )

    private fun scoreCandidate(
        info: MediaCodecInfo,
        caps: MediaCodecInfo.CodecCapabilities,
        surfaceColor: Int?,
        yuvColor: Int?,
    ): Int {
        var score = 0
        try {
            val vCaps = caps.videoCapabilities
            if (vCaps != null) {
                if (vCaps.isSizeSupported(1920, 1080) && vCaps.areSizeAndRateSupported(1920, 1080, 60.0)) {
                    score += 40
                } else if (vCaps.isSizeSupported(1920, 1080) && vCaps.areSizeAndRateSupported(1920, 1080, 30.0)) {
                    score += 30
                } else if (vCaps.isSizeSupported(1920, 1080)) {
                    score += 25
                }
                if (vCaps.isSizeSupported(1280, 720) && vCaps.areSizeAndRateSupported(1280, 720, 30.0)) {
                    score += 20
                } else if (vCaps.isSizeSupported(1280, 720)) {
                    score += 10
                }
            }
        } catch (_: Throwable) {
        }
        if (sharedContext != null) {
            score += if (surfaceColor != null) 8 else 4
        }
        if (yuvColor != null) score += 4
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            if (info.isHardwareAccelerated) score += 4
            if (!info.isAlias) score += 2
        }
        return score
    }

    private fun findHardwareDecoders(type: VideoCodecMimeType): List<CandidateDecoder> {
        val list = try {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        } catch (_: Throwable) {
            return emptyList()
        }
        val candidates = mutableListOf<CandidateDecoder>()
        for (info in list) {
            if (info.isEncoder) continue
            if (info.name.endsWith(".secure", ignoreCase = true)) continue
            if (MediaCodecUtils.isSoftwareOnly(info)) continue
            if (!MediaCodecUtils.codecSupportsType(info, type)) continue
            val caps = try {
                info.getCapabilitiesForType(type.mimeType())
            } catch (_: Throwable) {
                continue
            }
            val requiresSecure = try {
                caps.isFeatureRequired(MediaCodecInfo.CodecCapabilities.FEATURE_SecurePlayback)
            } catch (_: Throwable) {
                false
            }
            if (requiresSecure) continue
            val yuv = MediaCodecUtils.selectColorFormat(MediaCodecUtils.DECODER_COLOR_FORMATS, caps)
            val surface = MediaCodecUtils.selectColorFormat(MediaCodecUtils.TEXTURE_COLOR_FORMATS, caps)
            // Without a supported YUV output color format we can only decode via EGL Surface texture
            if (yuv == null && sharedContext == null) continue
            val score = scoreCandidate(info, caps, surface, yuv)
            candidates.add(CandidateDecoder(info, surface, yuv, score))
        }
        return candidates.sortedByDescending { it.score }
    }

    private fun buildHardwareDecoderInstance(
        candidate: CandidateDecoder,
        type: VideoCodecMimeType,
        useSurface: Boolean,
    ): VideoDecoder {
        // AndroidVideoDecoder validates colorFormat against MediaCodecUtils.DECODER_COLOR_FORMATS
        // in its constructor, even though Surface mode (sharedContext != null) ignores colorFormat
        // and renders directly to the EGL SurfaceTexture.
        val colorFormat = if (useSurface) {
            candidate.yuvColor ?: MediaCodecUtils.DECODER_COLOR_FORMATS[0]
        } else {
            candidate.yuvColor
                ?: throw IllegalStateException("No YUV decoder color format for ${candidate.info.name}")
        }
        return AndroidVideoDecoder(
            MediaCodecWrapperFactoryImpl(),
            candidate.info.name,
            type,
            colorFormat,
            if (useSurface) sharedContext else null,
        )
    }

    private fun safeGetSupportedCodecs(factory: VideoDecoderFactory?): Array<VideoCodecInfo> {
        if (factory == null) return emptyArray()
        return try {
            factory.supportedCodecs
        } catch (_: Throwable) {
            emptyArray()
        }
    }

    private fun safeCreateDecoder(
        factory: VideoDecoderFactory?,
        codecType: VideoCodecInfo,
    ): VideoDecoder? {
        if (factory == null) return null
        return try {
            factory.createDecoder(codecType)
        } catch (_: Throwable) {
            null
        }
    }

    override fun createDecoder(codecType: VideoCodecInfo): VideoDecoder? {
        val type = try {
            VideoCodecMimeType.valueOf(codecType.name.uppercase(Locale.ROOT))
        } catch (_: Exception) {
            null
        }
        val normalizedCodecInfo = if (type != null && codecType.name != type.name) {
            VideoCodecInfo(type.name, codecType.params)
        } else {
            codecType
        }

        val hwCandidates = if (type != null) findHardwareDecoders(type) else emptyList()
        val hasPlatformSw = type != null && safeGetSupportedCodecs(platformSoftwareYuvFactory).any {
            it.name.equals(type.name, ignoreCase = true)
        }

        val attempts = mutableListOf<() -> VideoDecoder?>()

        // 1. Hardware Surface texture decoders (zero-copy when EGL context is available)
        if (type != null && sharedContext != null) {
            for (c in hwCandidates) {
                attempts.add {
                    try {
                        buildHardwareDecoderInstance(c, type, useSurface = true)
                    } catch (_: Throwable) {
                        null
                    }
                }
            }
        }

        // 2. Hardware YUV ByteBuffer decoders
        if (type != null) {
            for (c in hwCandidates) {
                if (c.yuvColor != null) {
                    attempts.add {
                        try {
                            buildHardwareDecoderInstance(c, type, useSurface = false)
                        } catch (_: Throwable) {
                            null
                        }
                    }
                }
            }
        }

        // 3. Platform Software decoders (c2.android.avc.decoder / OMX.google.h264.decoder, etc.)
        if (hasPlatformSw) {
            platformSoftwareSurfaceFactory?.let { swSurface ->
                attempts.add {
                    safeCreateDecoder(swSurface, normalizedCodecInfo)
                }
            }
            attempts.add {
                safeCreateDecoder(platformSoftwareYuvFactory, normalizedCodecInfo)
            }
        }

        // 4. Native SoftwareVideoDecoderFactory (libvpx VP8/VP9, dav1d AV1)
        val softwareDecoder = safeCreateDecoder(softwareVideoDecoderFactory, codecType)

        if (attempts.isEmpty()) {
            return softwareDecoder
        }

        val primaryName = hwCandidates.firstOrNull()?.info?.name
            ?: "PlatformSoftware(${normalizedCodecInfo.name})"
        val javaFallbackDecoder = FallbackVideoDecoder(primaryName, attempts)

        return if (softwareDecoder != null) {
            // VideoDecoderFallback constructor takes (fallback, primary)
            VideoDecoderFallback(softwareDecoder, javaFallbackDecoder)
        } else {
            javaFallbackDecoder
        }
    }

    override fun getSupportedCodecs(): Array<VideoCodecInfo> {
        val supported = LinkedHashSet<VideoCodecInfo>()
        val platformSwCodecs = safeGetSupportedCodecs(platformSoftwareYuvFactory)
        val nativeSwCodecs = safeGetSupportedCodecs(softwareVideoDecoderFactory)

        val hasH264 = findHardwareDecoders(VideoCodecMimeType.H264).isNotEmpty() ||
            platformSwCodecs.any { it.name.equals(VideoCodecMimeType.H264.name, ignoreCase = true) } ||
            nativeSwCodecs.any { it.name.equals(VideoCodecMimeType.H264.name, ignoreCase = true) }
        if (hasH264) {
            // Advertise BOTH Constrained Baseline (42e01f) and Constrained High (640c1f)
            // whenever any hardware or platform-software H.264 decoder exists.
            supported.add(
                VideoCodecInfo(
                    VideoCodecMimeType.H264.name,
                    MediaCodecUtils.getCodecProperties(VideoCodecMimeType.H264, false),
                ),
            )
            supported.add(
                VideoCodecInfo(
                    VideoCodecMimeType.H264.name,
                    MediaCodecUtils.getCodecProperties(VideoCodecMimeType.H264, true),
                ),
            )
        }

        for (type in listOf(VideoCodecMimeType.VP8, VideoCodecMimeType.VP9)) {
            val hasCodec = findHardwareDecoders(type).isNotEmpty() ||
                platformSwCodecs.any { it.name.equals(type.name, ignoreCase = true) } ||
                nativeSwCodecs.any { it.name.equals(type.name, ignoreCase = true) }
            if (hasCodec) {
                supported.add(
                    VideoCodecInfo(
                        type.name,
                        MediaCodecUtils.getCodecProperties(type, false),
                    ),
                )
            }
        }

        // Preserve any extra codecs/profiles from native SoftwareVideoDecoderFactory
        // (e.g. VP9 profile-id=0/2, AV1), deduplicated via VideoCodecInfo.equals.
        for (codec in nativeSwCodecs) {
            supported.add(codec)
        }

        return supported.toTypedArray()
    }
}

private class FallbackVideoDecoder(
    private val primaryName: String,
    private val attempts: List<() -> VideoDecoder?>,
) : VideoDecoder {

    @Volatile
    private var activeDecoder: VideoDecoder? = null
    private var activeAttemptIndex: Int = -1
    private var savedSettings: VideoDecoder.Settings? = null
    private var savedCallback: VideoDecoder.Callback? = null

    override fun createNativeVideoDecoder(): Long = 0L

    override fun initDecode(
        settings: VideoDecoder.Settings,
        callback: VideoDecoder.Callback,
    ): VideoCodecStatus {
        releaseActive()
        savedSettings = settings
        savedCallback = callback
        return tryInitFrom(0, settings, callback)
    }

    private fun tryInitFrom(
        startIndex: Int,
        settings: VideoDecoder.Settings,
        callback: VideoDecoder.Callback,
    ): VideoCodecStatus {
        var lastStatus = VideoCodecStatus.FALLBACK_SOFTWARE
        for (idx in startIndex until attempts.size) {
            val dec = try {
                attempts[idx]()
            } catch (_: Throwable) {
                null
            } ?: continue

            // Safety guard: never invoke Java initDecode() on a WrappedNativeVideoDecoder
            // (which always throws UnsupportedOperationException); native SW decoders are
            // handled via WebRTC's VideoDecoderFallback wrapper instead.
            if (dec is WrappedNativeVideoDecoder) {
                continue
            }

            val status = try {
                dec.initDecode(settings, callback)
            } catch (_: Throwable) {
                VideoCodecStatus.ERROR
            }
            if (status == VideoCodecStatus.OK) {
                activeDecoder = dec
                activeAttemptIndex = idx
                return VideoCodecStatus.OK
            }
            lastStatus = status
            try {
                dec.release()
            } catch (_: Throwable) {
            }
        }
        return lastStatus
    }

    override fun release(): VideoCodecStatus {
        savedSettings = null
        savedCallback = null
        activeAttemptIndex = -1
        return releaseActive()
    }

    private fun releaseActive(): VideoCodecStatus {
        val dec = activeDecoder ?: return VideoCodecStatus.OK
        activeDecoder = null
        return try {
            dec.release()
        } catch (_: Throwable) {
            VideoCodecStatus.ERROR
        }
    }

    override fun decode(frame: EncodedImage, info: VideoDecoder.DecodeInfo): VideoCodecStatus {
        val savedPos = try {
            frame.buffer?.position()
        } catch (_: Throwable) {
            null
        }
        while (true) {
            val dec = activeDecoder ?: return VideoCodecStatus.UNINITIALIZED
            val status = try {
                dec.decode(frame, info)
            } catch (_: Throwable) {
                VideoCodecStatus.FALLBACK_SOFTWARE
            }
            if (status != VideoCodecStatus.FALLBACK_SOFTWARE) {
                return status
            }
            val nextIdx = activeAttemptIndex + 1
            val settings = savedSettings
            val callback = savedCallback
            if (nextIdx >= attempts.size || settings == null || callback == null) {
                return VideoCodecStatus.FALLBACK_SOFTWARE
            }
            releaseActive()
            val nextWidth = if (frame.encodedWidth > 0) frame.encodedWidth else settings.width
            val nextHeight = if (frame.encodedHeight > 0) frame.encodedHeight else settings.height
            val updatedSettings = VideoDecoder.Settings(
                settings.numberOfCores,
                nextWidth,
                nextHeight,
            )
            savedSettings = updatedSettings
            if (tryInitFrom(nextIdx, updatedSettings, callback) != VideoCodecStatus.OK) {
                return VideoCodecStatus.FALLBACK_SOFTWARE
            }
            if (savedPos != null) {
                try {
                    frame.buffer?.position(savedPos)
                } catch (_: Throwable) {
                }
            }
        }
    }

    override fun getImplementationName(): String {
        return activeDecoder?.implementationName ?: primaryName
    }
}

fun createUniversalVideoDecoderFactory(eglContext: EglBase.Context?): VideoDecoderFactory {
    return UniversalHardwareDecoderFactory(eglContext)
}
