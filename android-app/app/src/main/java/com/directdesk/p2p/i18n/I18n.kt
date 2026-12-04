package com.directdesk.p2p.i18n

import android.content.Context
import org.json.JSONObject
import java.util.Locale

data class LanguageMeta(
    val code: String,
    val nativeName: String,
    val rtl: Boolean,
)

object I18n {
    @Volatile
    private var loaded = false
    private var languages: List<LanguageMeta> = emptyList()
    private var strings: Map<String, Map<String, String>> = emptyMap()

    fun ensureLoaded(context: Context) {
        if (loaded) return
        synchronized(this) {
            if (loaded) return
            val json = context.assets.open("locales.json").bufferedReader(Charsets.UTF_8).use { it.readText() }
            loadFromJson(json)
        }
    }

    fun loadFromJson(rawJson: String) {
        val root = JSONObject(rawJson)
        val langArr = root.getJSONArray("languages")
        val langList = mutableListOf<LanguageMeta>()
        for (i in 0 until langArr.length()) {
            val o = langArr.getJSONObject(i)
            langList.add(
                LanguageMeta(
                    code = o.getString("code"),
                    nativeName = o.getString("nativeName"),
                    rtl = o.optBoolean("rtl", false),
                ),
            )
        }

        val strObj = root.getJSONObject("strings")
        val strMap = mutableMapOf<String, Map<String, String>>()
        val langKeys = strObj.keys()
        while (langKeys.hasNext()) {
            val lCode = langKeys.next()
            val inner = strObj.getJSONObject(lCode)
            val m = mutableMapOf<String, String>()
            val kIter = inner.keys()
            while (kIter.hasNext()) {
                val k = kIter.next()
                m[k] = inner.getString(k)
            }
            strMap[lCode] = m
        }

        languages = langList
        strings = strMap
        loaded = true
    }

    fun supportedLanguages(): List<LanguageMeta> = languages

    fun resolveLanguage(savedCode: String?): String {
        val codes = languages.map { it.code }.toSet()
        if (!savedCode.isNullOrBlank() && savedCode in codes) return savedCode
        val sys = Locale.getDefault().language.lowercase(Locale.US)
        if (sys in codes) return sys
        return if ("en" in codes) "en" else languages.firstOrNull()?.code ?: "en"
    }

    fun nativeName(code: String): String =
        languages.firstOrNull { it.code == code }?.nativeName ?: code

    fun isRtl(code: String): Boolean =
        languages.firstOrNull { it.code == code }?.rtl ?: false

    fun t(lang: String, key: String, vararg args: Pair<String, String>): String {
        val dict = strings[lang] ?: strings["en"] ?: emptyMap()
        var text = dict[key] ?: strings["en"]?.get(key) ?: key
        for ((k, v) in args) {
            text = text.replace("{$k}", v)
        }
        return text
    }
}
