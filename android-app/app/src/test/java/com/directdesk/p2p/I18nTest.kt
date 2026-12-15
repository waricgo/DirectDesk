package com.directdesk.p2p

import com.directdesk.p2p.i18n.I18n
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class I18nTest {

    @Test
    fun localesAssetHasTwentyLanguagesAndFullKeyParity() {
        val assetFile = File("src/main/assets/locales.json")
        assertTrue("Expected locales.json at ${assetFile.absolutePath}", assetFile.exists())
        val assetRaw = assetFile.readText(Charsets.UTF_8)

        val protocolFile = File("../../protocol/locales.json")
        if (protocolFile.exists()) {
            assertEquals(
                "android-app/app/src/main/assets/locales.json must match protocol/locales.json",
                protocolFile.readText(Charsets.UTF_8),
                assetRaw,
            )
        }

        I18n.loadFromJson(assetRaw)

        val langs = I18n.supportedLanguages()
        assertEquals(20, langs.size)
        assertEquals(20, langs.map { it.code }.toSet().size)

        assertTrue(I18n.isRtl("ar"))
        assertFalse(I18n.isRtl("ru"))
        assertEquals("Русский", I18n.nativeName("ru"))
        assertEquals("English", I18n.nativeName("en"))

        assertEquals(
            "Доверенные устройства (2)",
            I18n.t("ru", "trustedDevicesCount", "count" to "2"),
        )
        assertEquals(
            "Trusted devices (2)",
            I18n.t("en", "trustedDevicesCount", "count" to "2"),
        )

        val newKeys = listOf(
            "modeTouchpad",
            "modeDirectTouch",
            "modeHandPan",
            "btnCursorFollow",
            "btnRightClickShort",
            "btnMiddleClickShort",
            "btnKeyboard",
            "titleMonitors",
            "titleStreamQuality",
            "hintKeyboardInput",
            "toastPressBackAgain",
            "captureStopped",
            "androidRestrictedHint",
            "btnTrustedDevices",
            "btnRotateScreen",
            "titleAndroidNav",
            "toastFileSent",
            "lblTurnServer",
            "lblTurnUser",
            "lblTurnPass",
        )

        for (key in newKeys) {
            for (lang in langs) {
                val translated = I18n.t(lang.code, key)
                assertTrue(
                    "Missing or empty key '$key' for language '${lang.code}'",
                    translated.isNotBlank() && translated != key,
                )
            }
            assertNotEquals("", I18n.t("ru", key))
            assertNotEquals("", I18n.t("en", key))
        }
    }
}
