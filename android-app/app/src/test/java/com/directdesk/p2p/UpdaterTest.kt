package com.directdesk.p2p

import com.directdesk.p2p.update.AppUpdater
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class UpdaterTest {

    @Test
    fun semverComparatorHandlesStableAndPrerelease() {
        assertTrue(AppUpdater.compareSemver("v1.0.3-alpha", "1.0.2-alpha") > 0)
        assertTrue(AppUpdater.compareSemver("1.0.2", "1.0.2-alpha") > 0)
        assertTrue(AppUpdater.compareSemver("1.1.0-alpha", "1.0.9") > 0)
        assertEquals(0, AppUpdater.compareSemver("v1.0.2-alpha", "1.0.2-alpha"))
        assertTrue(AppUpdater.compareSemver("1.0.0", "1.0.1-alpha") < 0)
    }

    @Test
    fun parsesGitHubReleasesAndCustomManifest() {
        val ghJson = """
            [
              {
                "tag_name": "v1.0.3-alpha",
                "draft": false,
                "body": "Auto-update test",
                "assets": [
                  {
                    "name": "DirectDesk-Android-Universal.apk",
                    "browser_download_url": "https://example.com/DirectDesk.apk",
                    "size": 34000000,
                    "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                  }
                ]
              }
            ]
        """.trimIndent()

        val info = AppUpdater.parseUpdateInfo(ghJson, "1.0.2-alpha")
        assertTrue(info.available)
        assertEquals("1.0.3-alpha", info.latestVersion)
        assertEquals("https://example.com/DirectDesk.apk", info.downloadUrl)
        assertEquals(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            info.sha256,
        )

        val upToDate = AppUpdater.parseUpdateInfo(ghJson, "1.0.3-alpha")
        assertFalse(upToDate.available)

        val customJson = """
            {
              "version": "1.1.0",
              "notes": "Self-hosted",
              "androidUrl": "https://cdn.example.com/app.apk",
              "androidSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            }
        """.trimIndent()
        val custom = AppUpdater.parseUpdateInfo(customJson, "1.0.2-alpha")
        assertTrue(custom.available)
        assertEquals("1.1.0", custom.latestVersion)
        assertEquals("https://cdn.example.com/app.apk", custom.downloadUrl)
    }
}
