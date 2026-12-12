package com.directdesk.p2p.ui

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import com.directdesk.p2p.BuildConfig
import com.directdesk.p2p.R
import com.directdesk.p2p.crypto.ConfigStore
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.i18n.I18n
import com.directdesk.p2p.service.RemoteAssistService
import com.directdesk.p2p.service.ScreenHostService
import com.directdesk.p2p.update.AppUpdater
import com.directdesk.p2p.update.UpdateInfo
import com.directdesk.p2p.webrtc.IncomingAuthPrompt
import java.io.File
import java.util.concurrent.Executors

class MainActivity : AppCompatActivity() {

    private lateinit var configStore: ConfigStore
    private lateinit var lang: String
    private lateinit var codeText: TextView
    private lateinit var statusText: TextView
    private lateinit var accessText: TextView
    private lateinit var passwordText: TextView
    private lateinit var trustedText: TextView
    private val updateExecutor = Executors.newSingleThreadExecutor()
    private var pendingUpdateApk: File? = null

    private fun tr(key: String, vararg args: Pair<String, String>): String = I18n.t(lang, key, *args)

    private val projectionLauncher =
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { res ->
            if (res.resultCode == Activity.RESULT_OK && res.data != null) {
                val svc = Intent(this, ScreenHostService::class.java).apply {
                    putExtra(ScreenHostService.EXTRA_RESULT_CODE, res.resultCode)
                    putExtra(ScreenHostService.EXTRA_PROJECTION_DATA, res.data)
                }
                ContextCompat.startForegroundService(this, svc)
                refreshUi()
            } else {
                Toast.makeText(this, tr("androidToastProjectionDenied"), Toast.LENGTH_SHORT).show()
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        I18n.ensureLoaded(this)
        configStore = ConfigStore(this)
        lang = I18n.resolveLanguage(configStore.language)
        window.decorView.layoutDirection =
            if (I18n.isRtl(lang)) View.LAYOUT_DIRECTION_RTL else View.LAYOUT_DIRECTION_LTR

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 100)
            }
        }

        val identity = configStore.getOrCreateIdentity()
        val fingerprint = E2eeCrypto.computeKeyFingerprint(identity.pubKeySpkiB64)

        val scroll = ScrollView(this).apply {
            setBackgroundColor(Color.parseColor("#0B101B"))
            isFillViewport = true
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(24), dp(24), dp(24))
        }
        scroll.addView(root)

        val title = TextView(this).apply {
            text = tr("androidTitle")
            textSize = 24f
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.parseColor("#F1F5F9"))
        }
        val subtitle = TextView(this).apply {
            text = tr("androidSubtitle", "fp" to fingerprint)
            textSize = 14f
            setTextColor(Color.parseColor("#94A3B8"))
            setPadding(0, dp(4), 0, dp(18))
        }
        root.addView(title)
        root.addView(subtitle)

        val codeCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundResource(R.drawable.focusable_card_bg)
            setPadding(dp(20), dp(18), dp(20), dp(18))
        }
        codeCard.addView(TextView(this).apply {
            text = tr("androidCodeHeader")
            textSize = 13f
            setTextColor(Color.parseColor("#94A3B8"))
        })
        codeText = TextView(this).apply {
            text = E2eeCrypto.formatDeviceId(configStore.deviceId)
            textSize = 38f
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.parseColor("#60A5FA"))
            letterSpacing = 0.08f
            setPadding(0, dp(6), 0, dp(6))
        }
        statusText = TextView(this).apply {
            textSize = 15f
            setTextColor(Color.parseColor("#34D399"))
        }
        accessText = TextView(this).apply {
            textSize = 14f
            setPadding(0, dp(4), 0, 0)
        }
        passwordText = TextView(this).apply {
            textSize = 14f
            setTextColor(Color.parseColor("#CBD5E1"))
            setPadding(0, dp(4), 0, 0)
        }
        trustedText = TextView(this).apply {
            textSize = 14f
            setTextColor(Color.parseColor("#CBD5E1"))
            setPadding(0, dp(4), 0, 0)
        }
        codeCard.addView(codeText)
        codeCard.addView(statusText)
        codeCard.addView(accessText)
        codeCard.addView(passwordText)
        codeCard.addView(trustedText)
        root.addView(codeCard, cardParams())

        val btnStart = makeTvButton(tr("androidBtnStart")) {
            val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
            projectionLauncher.launch(mpm.createScreenCaptureIntent())
        }
        val btnStop = makeTvButton(tr("androidBtnStop")) {
            val stop = Intent(this, ScreenHostService::class.java).apply {
                action = ScreenHostService.ACTION_STOP
            }
            startService(stop)
            refreshUi()
        }
        val btnAccessibility = makeTvButton(tr("androidBtnAccessibility")) {
            startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
        }
        val btnPassword = makeTvButton(tr("androidBtnPassword")) {
            showPasswordDialog()
        }
        val btnCopy = makeTvButton(tr("androidBtnCopy")) {
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            cm.setPrimaryClip(ClipData.newPlainText("DirectDesk ID", configStore.deviceId))
            Toast.makeText(this, tr("toastCodeCopied"), Toast.LENGTH_SHORT).show()
        }
        val btnViewer = makeTvButton(tr("androidBtnViewer")) {
            startActivity(Intent(this, ViewerActivity::class.java))
        }
        val btnLanguage = makeTvButton(tr("androidBtnLanguage", "lang" to I18n.nativeName(lang))) {
            showLanguageDialog()
        }
        val btnCheckUpdate = makeTvButton(tr("updateBtnCheck")) {
            checkUpdatesAsync(manual = true)
        }

        root.addView(btnStart, btnParams())
        root.addView(btnStop, btnParams())
        root.addView(btnAccessibility, btnParams())
        root.addView(btnPassword, btnParams())
        root.addView(btnCopy, btnParams())
        root.addView(btnViewer, btnParams())
        root.addView(btnLanguage, btnParams())
        root.addView(btnCheckUpdate, btnParams())

        setContentView(scroll)
        btnStart.requestFocus()
        checkUpdatesAsync(manual = false)

        ScreenHostService.statusCallback = { s ->
            statusText.text = tr("androidStatusPrefix", "status" to s)
        }
        ScreenHostService.promptCallback = { prompt ->
            showIncomingPromptDialog(prompt)
        }
    }

    override fun onResume() {
        super.onResume()
        refreshUi()
        ScreenHostService.pendingPrompt?.let {
            ScreenHostService.pendingPrompt = null
            showIncomingPromptDialog(it)
        }
        pendingUpdateApk?.let { apk ->
            if (packageManager.canRequestPackageInstalls()) {
                pendingUpdateApk = null
                AppUpdater.launchApkInstaller(this, apk)
            }
        }
    }

    override fun onDestroy() {
        ScreenHostService.statusCallback = null
        ScreenHostService.promptCallback = null
        updateExecutor.shutdownNow()
        super.onDestroy()
    }

    private fun checkUpdatesAsync(manual: Boolean) {
        if (manual) {
            Toast.makeText(this, tr("updateChecking"), Toast.LENGTH_SHORT).show()
        }
        updateExecutor.execute {
            try {
                val info = AppUpdater.checkForUpdate(BuildConfig.VERSION_NAME, configStore.updateUrl, manual)
                runOnUiThread {
                    if (isFinishing || isDestroyed) return@runOnUiThread
                    if (info.available) {
                        showUpdateAvailableDialog(info)
                    } else if (manual) {
                        Toast.makeText(
                            this,
                            tr("updateUpToDate", "version" to BuildConfig.VERSION_NAME),
                            Toast.LENGTH_SHORT,
                        ).show()
                    }
                }
            } catch (e: Exception) {
                if (manual) {
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) {
                            Toast.makeText(
                                this,
                                tr("updateError", "err" to (e.message ?: "error")),
                                Toast.LENGTH_LONG,
                            ).show()
                        }
                    }
                }
            }
        }
    }

    private fun showUpdateAvailableDialog(info: UpdateInfo) {
        val msg = buildString {
            append(tr("updateAvailableBody"))
            if (info.notes.isNotBlank()) {
                append("\n\n")
                append(info.notes)
            }
        }
        val dlg = AlertDialog.Builder(this)
            .setTitle(tr("updateAvailableTitle", "version" to info.latestVersion))
            .setMessage(msg)
            .setPositiveButton(tr("updateBtnOk")) { _, _ -> startDownloadAndInstall(info) }
            .setNegativeButton(tr("updateBtnLater"), null)
            .create()
        dlg.show()
        dlg.getButton(AlertDialog.BUTTON_POSITIVE)?.requestFocus()
    }

    private fun startDownloadAndInstall(info: UpdateInfo) {
        val progressView = TextView(this).apply {
            text = tr("updateDownloading", "pct" to "0")
            textSize = 16f
            setPadding(dp(24), dp(18), dp(24), dp(18))
        }
        val dlg = AlertDialog.Builder(this)
            .setTitle(tr("updateAvailableTitle", "version" to info.latestVersion))
            .setView(progressView)
            .setCancelable(false)
            .create()
        dlg.show()

        updateExecutor.execute {
            try {
                val apkFile = AppUpdater.downloadApk(this, info) { pct ->
                    runOnUiThread {
                        progressView.text = if (pct >= 100) {
                            tr("updateInstalling")
                        } else {
                            tr("updateDownloading", "pct" to pct.toString())
                        }
                    }
                }
                runOnUiThread {
                    dlg.dismiss()
                    val started = AppUpdater.launchApkInstaller(this, apkFile)
                    if (!started) {
                        pendingUpdateApk = apkFile
                        Toast.makeText(this, tr("updateNeedInstallPerm"), Toast.LENGTH_LONG).show()
                    }
                }
            } catch (e: Exception) {
                runOnUiThread {
                    dlg.dismiss()
                    Toast.makeText(
                        this,
                        tr("updateError", "err" to (e.message ?: "download error")),
                        Toast.LENGTH_LONG,
                    ).show()
                }
            }
        }
    }

    private fun refreshUi() {
        val st = if (ScreenHostService.isRunning && ScreenHostService.currentStatus.isNotEmpty()) {
            ScreenHostService.currentStatus
        } else {
            tr("androidStatusIdle")
        }
        statusText.text = tr("androidStatusPrefix", "status" to st)

        val accOn = RemoteAssistService.isEnabled()
        accessText.text = if (accOn) tr("androidAccessOn") else tr("androidAccessOff")
        accessText.setTextColor(Color.parseColor(if (accOn) "#34D399" else "#FBBF24"))

        val hasPw = configStore.getPasswordRecord() != null
        passwordText.text =
            "${tr("permanentPasswordLabel")} ${if (hasPw) tr("passwordSet") else tr("passwordNotSet")}"
        val trustedCount = configStore.getTrustedPeers().size
        trustedText.text = tr("trustedDevicesCount", "count" to trustedCount.toString())
    }

    private fun showLanguageDialog() {
        val langs = I18n.supportedLanguages()
        val labels = langs.map { it.nativeName }.toTypedArray()
        val checked = langs.indexOfFirst { it.code == lang }.coerceAtLeast(0)
        AlertDialog.Builder(this)
            .setTitle(tr("androidChooseLanguage"))
            .setSingleChoiceItems(labels, checked) { dlg, which ->
                val chosen = langs[which].code
                configStore.language = chosen
                dlg.dismiss()
                recreate()
            }
            .setNegativeButton(tr("btnCancel"), null)
            .show()
    }

    private fun showPasswordDialog() {
        val input = EditText(this).apply {
            hint = tr("passwordPlaceholder")
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        AlertDialog.Builder(this)
            .setTitle(tr("androidPasswordDialogTitle"))
            .setMessage(tr("androidPasswordDialogMsg"))
            .setView(input)
            .setPositiveButton(tr("btnSave")) { _, _ ->
                configStore.setPassword(input.text.toString())
                refreshUi()
                Toast.makeText(this, tr("androidToastPasswordUpdated"), Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton(tr("btnCancel"), null)
            .show()
    }

    private fun showIncomingPromptDialog(prompt: IncomingAuthPrompt) {
        val dlg = AlertDialog.Builder(this)
            .setTitle(tr("incomingTitle"))
            .setMessage(
                tr(
                    "incomingBody",
                    "name" to prompt.deviceName,
                    "id" to E2eeCrypto.formatDeviceId(prompt.deviceId),
                ) + "\n${tr("securityCodeLabel")}: ${prompt.pairingCode}\n" +
                    tr("keyLabel", "fp" to prompt.fingerprint),
            )
            .setCancelable(false)
            .setPositiveButton(tr("btnAllowOnce")) { _, _ -> prompt.onDecision("allow") }
            .setNeutralButton(tr("btnAllowTrust")) { _, _ ->
                prompt.onDecision("allow_trust")
                refreshUi()
            }
            .setNegativeButton(tr("btnDeny")) { _, _ -> prompt.onDecision("deny") }
            .create()
        dlg.show()
        dlg.getButton(AlertDialog.BUTTON_POSITIVE)?.requestFocus()
    }

    private fun makeTvButton(label: String, onClick: () -> Unit): Button {
        return Button(this).apply {
            text = label
            isAllCaps = false
            textSize = 16f
            setTextColor(Color.WHITE)
            gravity = Gravity.START or Gravity.CENTER_VERTICAL
            setPadding(dp(18), dp(14), dp(18), dp(14))
            setBackgroundResource(R.drawable.focusable_btn_bg)
            isFocusable = true
            isFocusableInTouchMode = false
            setOnClickListener { onClick() }
        }
    }

    private fun cardParams() = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.WRAP_CONTENT,
    ).apply { bottomMargin = dp(16) }

    private fun btnParams() = LinearLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.WRAP_CONTENT,
    ).apply { bottomMargin = dp(10) }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()
}
