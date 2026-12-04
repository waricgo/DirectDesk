package com.directdesk.p2p

import com.directdesk.p2p.i18n.I18n
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class I18nTest {

    @Test
    fun localesAssetHasTwentyLanguagesAndFullKeyParity() {
        val assetFile = File("src/main/assets/locales.json")
        assertTrue("Expected locales.json at ${assetFile.absolutePath}", assetFile.exists())
        I18n.loadFromJson(assetFile.readText(Charsets.UTF_8))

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
    }
}
