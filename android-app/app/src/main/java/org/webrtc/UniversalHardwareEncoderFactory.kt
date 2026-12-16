package org.webrtc

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaCrypto
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.view.Surface
import com.directdesk.p2p.diag.DiagLog
import java.io.IOException
import java.nio.ByteBuffer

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
            LowLatencyMediaCodecWrapperFactory(),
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
        // Advertise H.264 Constrained Baseline (42e01f) ONLY — never High Profile (640c1f) —
        // so Android screen-sharing never negotiates High Profile B-frames or DPB reorder delay.
        val orderedTypes = listOf(
            VideoCodecMimeType.H264,
            VideoCodecMimeType.VP8,
            VideoCodecMimeType.VP9,
        )
        for (type in orderedTypes) {
            val candidates = findHardwareCodecs(type)
            if (candidates.isEmpty()) continue
            supported.add(
                VideoCodecInfo(
                    type.name,
                    MediaCodecUtils.getCodecProperties(type, false),
                ),
            )
        }
        return supported.toTypedArray()
    }
}

/**
 * MediaCodecWrapperFactory that forces zero-reorder low-latency H.264 encoding (Constrained
 * Baseline / Baseline profile + max-bframes=0 + low-latency hints) with a 4-tier MediaCodec
 * recreation fallback so MediaTek / Amlogic Codec2 drivers cannot silently default to High/Main
 * profile with B-frames and multi-frame lookahead.
 */
private class LowLatencyMediaCodecWrapperFactory(
    private val innerFactory: MediaCodecWrapperFactory = MediaCodecWrapperFactoryImpl(),
) : MediaCodecWrapperFactory {

    @Throws(IOException::class)
    override fun createByCodecName(name: String): MediaCodecWrapper {
        val initial = innerFactory.createByCodecName(name)
        return LowLatencyMediaCodecWrapper(name, innerFactory, initial)
    }
}

private class LowLatencyMediaCodecWrapper(
    private val codecName: String,
    private val innerFactory: MediaCodecWrapperFactory,
    initialDelegate: MediaCodecWrapper,
) : MediaCodecWrapper {

    @Volatile
    private var delegate: MediaCodecWrapper = initialDelegate

    override fun configure(
        format: MediaFormat?,
        surface: Surface?,
        crypto: MediaCrypto?,
        flags: Int,
    ) {
        if (format == null || (flags and MediaCodec.CONFIGURE_FLAG_ENCODE) == 0) {
            delegate.configure(format, surface, crypto, flags)
            return
        }
        val mime = try {
            format.getString(MediaFormat.KEY_MIME)
        } catch (_: Exception) {
            null
        }
        if (!MediaFormat.MIMETYPE_VIDEO_AVC.equals(mime, ignoreCase = true)) {
            delegate.configure(format, surface, crypto, flags)
            return
        }

        val profileLevels = try {
            delegate.codecInfo.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)?.profileLevels
        } catch (_: Throwable) {
            null
        }
        val (tier1Profile, tier1Level) = selectTier1ProfileAndLevel(profileLevels)
        val tier2Level = selectBaselineLevel(profileLevels, fallbackLevel = tier1Level)

        val tiers: List<Pair<Int, () -> MediaFormat>> = listOf(
            1 to { buildTier1Format(format, tier1Profile, tier1Level) },
            2 to { buildTier2Format(format, tier2Level) },
            3 to { buildTier3Format(format) },
            4 to { format },
        )

        var lastError: Exception? = null
        for (index in tiers.indices) {
            val (tier, formatBuilder) = tiers[index]
            val configured = try {
                val candidateFormat = formatBuilder()
                delegate.configure(candidateFormat, surface, crypto, flags)
                true
            } catch (e: Exception) {
                lastError = e
                if (index < tiers.lastIndex) {
                    recreateDelegate()
                }
                false
            }
            if (configured) {
                try {
                    DiagLog.log("CODEC", "h264_enc_configure codec=$codecName tier=$tier")
                } catch (_: Throwable) {
                }
                return
            }
        }
        throw (lastError ?: IllegalStateException("MediaCodec configure failed for $codecName"))
    }

    private fun recreateDelegate() {
        try {
            delegate.release()
        } catch (_: Throwable) {
        }
        delegate = try {
            innerFactory.createByCodecName(codecName)
        } catch (e: Exception) {
            throw IllegalStateException("Failed to recreate MediaCodec $codecName", e)
        }
    }

    override fun start() {
        delegate.start()
    }

    override fun flush() {
        delegate.flush()
    }

    override fun stop() {
        delegate.stop()
    }

    override fun release() {
        delegate.release()
    }

    override fun dequeueInputBuffer(timeoutUs: Long): Int {
        return delegate.dequeueInputBuffer(timeoutUs)
    }

    override fun queueInputBuffer(
        inputBufferIndex: Int,
        offset: Int,
        bufferSize: Int,
        presentationTimeUs: Long,
        flags: Int,
    ) {
        delegate.queueInputBuffer(inputBufferIndex, offset, bufferSize, presentationTimeUs, flags)
    }

    override fun dequeueOutputBuffer(info: MediaCodec.BufferInfo?, timeoutUs: Long): Int {
        return delegate.dequeueOutputBuffer(info, timeoutUs)
    }

    override fun releaseOutputBuffer(bufferIndex: Int, render: Boolean) {
        delegate.releaseOutputBuffer(bufferIndex, render)
    }

    override fun getInputFormat(): MediaFormat {
        return delegate.inputFormat
    }

    override fun getOutputFormat(): MediaFormat {
        return delegate.outputFormat
    }

    override fun getOutputFormat(index: Int): MediaFormat {
        return delegate.getOutputFormat(index)
    }

    override fun getInputBuffer(index: Int): ByteBuffer? {
        return delegate.getInputBuffer(index)
    }

    override fun getOutputBuffer(index: Int): ByteBuffer? {
        return delegate.getOutputBuffer(index)
    }

    override fun createInputSurface(): Surface {
        return delegate.createInputSurface()
    }

    override fun setParameters(params: Bundle?) {
        delegate.setParameters(params)
    }

    override fun getCodecInfo(): MediaCodecInfo {
        return delegate.codecInfo
    }

    private companion object {
        private const val KEY_MAX_B_FRAMES = "max-bframes"
        private const val KEY_LOW_LATENCY = "low-latency"
        private const val KEY_VENDOR_RTC_LOW_LATENCY = "vendor.rtc-ext-enc-low-latency.enable"

        private val SUPPORTED_AVC_LEVELS_DESC = intArrayOf(
            MediaCodecInfo.CodecProfileLevel.AVCLevel42,
            MediaCodecInfo.CodecProfileLevel.AVCLevel41,
            MediaCodecInfo.CodecProfileLevel.AVCLevel4,
            MediaCodecInfo.CodecProfileLevel.AVCLevel32,
            MediaCodecInfo.CodecProfileLevel.AVCLevel31,
            MediaCodecInfo.CodecProfileLevel.AVCLevel3,
            MediaCodecInfo.CodecProfileLevel.AVCLevel22,
            MediaCodecInfo.CodecProfileLevel.AVCLevel21,
            MediaCodecInfo.CodecProfileLevel.AVCLevel2,
            MediaCodecInfo.CodecProfileLevel.AVCLevel13,
            MediaCodecInfo.CodecProfileLevel.AVCLevel12,
            MediaCodecInfo.CodecProfileLevel.AVCLevel11,
            MediaCodecInfo.CodecProfileLevel.AVCLevel1b,
            MediaCodecInfo.CodecProfileLevel.AVCLevel1,
        )

        private val CLONE_STRING_KEYS = arrayOf(
            MediaFormat.KEY_MIME,
            MediaFormat.KEY_LANGUAGE,
            "codecs-string",
        )

        private val CLONE_NUMERIC_KEYS = arrayOf(
            MediaFormat.KEY_WIDTH,
            MediaFormat.KEY_HEIGHT,
            MediaFormat.KEY_MAX_WIDTH,
            MediaFormat.KEY_MAX_HEIGHT,
            MediaFormat.KEY_MAX_INPUT_SIZE,
            MediaFormat.KEY_BIT_RATE,
            MediaFormat.KEY_BITRATE_MODE,
            MediaFormat.KEY_COLOR_FORMAT,
            MediaFormat.KEY_COLOR_STANDARD,
            MediaFormat.KEY_COLOR_RANGE,
            MediaFormat.KEY_COLOR_TRANSFER,
            MediaFormat.KEY_I_FRAME_INTERVAL,
            MediaFormat.KEY_PROFILE,
            MediaFormat.KEY_LEVEL,
            MediaFormat.KEY_COMPLEXITY,
            "quality",
            MediaFormat.KEY_PRIORITY,
            MediaFormat.KEY_LATENCY,
            MediaFormat.KEY_OPERATING_RATE,
            MediaFormat.KEY_INTRA_REFRESH_PERIOD,
            MediaFormat.KEY_ROTATION,
            MediaFormat.KEY_STRIDE,
            MediaFormat.KEY_SLICE_HEIGHT,
            "prepend-sps-pps-to-idr-frames",
            KEY_MAX_B_FRAMES,
            KEY_LOW_LATENCY,
            "video-encoding-statistics-level",
            "vendor.google-av1enc.encoding-preset.int32.value",
        )

        private val CLONE_FLOAT_PREFERRED_KEYS = arrayOf(
            MediaFormat.KEY_FRAME_RATE,
            MediaFormat.KEY_CAPTURE_RATE,
        )

        private val CLONE_LONG_KEYS = arrayOf(
            MediaFormat.KEY_DURATION,
            MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER,
            "max-pts-gap-to-encoder",
        )

        private val CLONE_BYTE_BUFFER_KEYS = arrayOf(
            "csd-0",
            "csd-1",
            "csd-2",
            MediaFormat.KEY_HDR_STATIC_INFO,
        )

        private fun selectTier1ProfileAndLevel(
            profileLevels: Array<out MediaCodecInfo.CodecProfileLevel>?,
        ): Pair<Int, Int> {
            val levels = profileLevels.orEmpty()
            val hasConstrainedBaseline = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1 &&
                levels.any { it.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileConstrainedBaseline }
            val profile = if (hasConstrainedBaseline) {
                MediaCodecInfo.CodecProfileLevel.AVCProfileConstrainedBaseline
            } else {
                MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline
            }
            val level = selectAvcLevel(levels, profile)
                ?: selectAvcLevel(levels, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
                ?: MediaCodecInfo.CodecProfileLevel.AVCLevel41
            return profile to level
        }

        private fun selectBaselineLevel(
            profileLevels: Array<out MediaCodecInfo.CodecProfileLevel>?,
            fallbackLevel: Int,
        ): Int {
            val levels = profileLevels.orEmpty()
            return selectAvcLevel(levels, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
                ?: fallbackLevel
        }

        private fun selectAvcLevel(
            levels: Array<out MediaCodecInfo.CodecProfileLevel>,
            targetProfile: Int,
        ): Int? {
            var maxLevel = 0
            for (pl in levels) {
                if (pl.profile == targetProfile && pl.level > maxLevel) {
                    maxLevel = pl.level
                }
            }
            if (maxLevel <= 0) return null
            if (maxLevel >= MediaCodecInfo.CodecProfileLevel.AVCLevel42) {
                return MediaCodecInfo.CodecProfileLevel.AVCLevel42
            }
            for (candidate in SUPPORTED_AVC_LEVELS_DESC) {
                if (maxLevel >= candidate) {
                    return candidate
                }
            }
            return maxLevel
        }

        private fun buildTier1Format(base: MediaFormat, profile: Int, level: Int): MediaFormat {
            return cloneMediaFormat(base).apply {
                setInteger(MediaFormat.KEY_PROFILE, profile)
                setInteger(MediaFormat.KEY_LEVEL, level)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    setInteger(KEY_MAX_B_FRAMES, 0)
                }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    setInteger(KEY_LOW_LATENCY, 1)
                }
                // KEY_LATENCY ("latency") is API 26+ (matches minSdk = 26)
                setInteger(MediaFormat.KEY_LATENCY, 0)
                setInteger(MediaFormat.KEY_PRIORITY, 0)
                setInteger(MediaFormat.KEY_OPERATING_RATE, 60)
                setInteger(KEY_VENDOR_RTC_LOW_LATENCY, 1)
            }
        }

        private fun buildTier2Format(base: MediaFormat, level: Int): MediaFormat {
            return cloneMediaFormat(base).apply {
                setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
                setInteger(MediaFormat.KEY_LEVEL, level)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    setInteger(KEY_MAX_B_FRAMES, 0)
                }
                setInteger(MediaFormat.KEY_PRIORITY, 0)
            }
        }

        private fun buildTier3Format(base: MediaFormat): MediaFormat {
            return cloneMediaFormat(base).apply {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    setInteger(KEY_MAX_B_FRAMES, 0)
                }
                setInteger(MediaFormat.KEY_PRIORITY, 0)
            }
        }

        private fun cloneMediaFormat(source: MediaFormat): MediaFormat {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                return MediaFormat(source)
            }
            val copy = MediaFormat()
            for (key in CLONE_STRING_KEYS) {
                if (!source.containsKey(key)) continue
                try {
                    source.getString(key)?.let { copy.setString(key, it) }
                } catch (_: Exception) {
                }
            }
            for (key in CLONE_NUMERIC_KEYS) {
                if (!source.containsKey(key)) continue
                copyNumericKey(source, copy, key)
            }
            for (key in CLONE_FLOAT_PREFERRED_KEYS) {
                if (!source.containsKey(key)) continue
                copyFloatPreferredKey(source, copy, key)
            }
            for (key in CLONE_LONG_KEYS) {
                if (!source.containsKey(key)) continue
                copyLongKey(source, copy, key)
            }
            for (key in CLONE_BYTE_BUFFER_KEYS) {
                if (!source.containsKey(key)) continue
                try {
                    source.getByteBuffer(key)?.let { copy.setByteBuffer(key, it.duplicate()) }
                } catch (_: Exception) {
                }
            }
            return copy
        }

        private fun copyNumericKey(src: MediaFormat, dst: MediaFormat, key: String) {
            try {
                dst.setInteger(key, src.getInteger(key))
                return
            } catch (_: Exception) {
            }
            try {
                dst.setFloat(key, src.getFloat(key))
                return
            } catch (_: Exception) {
            }
            try {
                dst.setLong(key, src.getLong(key))
            } catch (_: Exception) {
            }
        }

        private fun copyFloatPreferredKey(src: MediaFormat, dst: MediaFormat, key: String) {
            try {
                dst.setFloat(key, src.getFloat(key))
                return
            } catch (_: Exception) {
            }
            try {
                dst.setInteger(key, src.getInteger(key))
            } catch (_: Exception) {
            }
        }

        private fun copyLongKey(src: MediaFormat, dst: MediaFormat, key: String) {
            try {
                dst.setLong(key, src.getLong(key))
                return
            } catch (_: Exception) {
            }
            try {
                dst.setInteger(key, src.getInteger(key))
            } catch (_: Exception) {
            }
        }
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
