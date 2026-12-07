package org.webrtc

import android.media.MediaCodecInfo
import android.media.MediaCodecList

/**
 * Hardware VideoEncoderFactory that accepts ALL hardware-accelerated Android encoders
 * (including Amlogic OMX.amlogic./c2.amlogic., Rockchip, MediaTek, Allwinner, Qualcomm, Exynos)
 * and prioritizes H.264 so low-power Android TV boxes stream smoothly at 30–60 FPS.
 */
class UniversalHardwareEncoderFactory(
    eglContext: EglBase.Context?,
) : VideoEncoderFactory {

    private val sharedContext: EglBase14.Context? = eglContext as? EglBase14.Context

    private fun findHardwareCodec(type: VideoCodecMimeType): MediaCodecInfo? {
        val list = try {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        } catch (_: Exception) {
            return null
        }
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
            if (yuv != null) return info
        }
        return null
    }

    private fun isH264HighProfileSupported(caps: MediaCodecInfo.CodecCapabilities): Boolean {
        return caps.profileLevels?.any {
            it.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileHigh
        } == true
    }

    override fun createEncoder(input: VideoCodecInfo): VideoEncoder? {
        val type = try {
            VideoCodecMimeType.valueOf(input.name.uppercase())
        } catch (_: Exception) {
            return null
        }
        val info = findHardwareCodec(type) ?: return null
        return try {
            val caps = info.getCapabilitiesForType(type.mimeType())
            val surfaceColor = MediaCodecUtils.selectColorFormat(
                MediaCodecUtils.TEXTURE_COLOR_FORMATS,
                caps,
            )
            val yuvColor = MediaCodecUtils.selectColorFormat(
                MediaCodecUtils.ENCODER_COLOR_FORMATS,
                caps,
            ) ?: return null

            val bitrateAdjuster = if (info.name.startsWith("OMX.Exynos.", ignoreCase = true)) {
                DynamicBitrateAdjuster()
            } else {
                BaseBitrateAdjuster()
            }

            HardwareVideoEncoder(
                MediaCodecWrapperFactoryImpl(),
                info.name,
                type,
                surfaceColor,
                yuvColor,
                input.params,
                5,      // 5s periodic IDR reduces Wi-Fi IDR burst spikes while RTCP PLI recovers packet loss
                10_000, // 10s safety-net forced IDR for vendor drivers
                bitrateAdjuster,
                sharedContext,
            )
        } catch (_: Exception) {
            null
        }
    }

    override fun getSupportedCodecs(): Array<VideoCodecInfo> {
        val supported = mutableListOf<VideoCodecInfo>()
        // Prioritize H.264 High Profile (then Constrained Baseline) so desktops get crisp text & UI
        val orderedTypes = listOf(
            VideoCodecMimeType.H264,
            VideoCodecMimeType.VP8,
            VideoCodecMimeType.VP9,
        )
        for (type in orderedTypes) {
            val info = findHardwareCodec(type) ?: continue
            if (type == VideoCodecMimeType.H264) {
                val supportsHigh = try {
                    isH264HighProfileSupported(info.getCapabilitiesForType(type.mimeType()))
                } catch (_: Exception) {
                    false
                }
                if (supportsHigh) {
                    supported.add(
                        VideoCodecInfo(
                            type.name,
                            MediaCodecUtils.getCodecProperties(type, true),
                        ),
                    )
                }
                supported.add(
                    VideoCodecInfo(
                        type.name,
                        MediaCodecUtils.getCodecProperties(type, false),
                    ),
                )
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

fun createUniversalVideoEncoderFactory(eglContext: EglBase.Context?): VideoEncoderFactory {
    return DefaultVideoEncoderFactory(UniversalHardwareEncoderFactory(eglContext))
}
