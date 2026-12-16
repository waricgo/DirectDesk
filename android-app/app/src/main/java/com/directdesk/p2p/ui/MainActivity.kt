package com.directdesk.p2p.ui

import android.Manifest
import android.app.Activity
import android.app.UiModeManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.StateListDrawable
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.text.InputType
import android.text.TextUtils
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
import com.directdesk.p2p.diag.DiagLog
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
    private val diagExecutor = Executors.newSingleThreadExecutor()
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
        DiagLog.init(applicationContext)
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
            setOnClickListener { showTrustedDevicesDialog() }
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
            openAccessibilityWithGuidance()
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
        val btnTrustedDevices = makeTvButton(tr("btnTrustedDevices")) {
            showTrustedDevicesDialog()
        }
        val btnNetworkSettings = makeTvButton(tr("btnNetworkSettings")) {
            showNetworkSettingsDialog()
        }
        val btnSessionLog = makeTvButton("📄 ${tr("btnSessionLog")}") {
            showSessionLogDialog()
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
        root.addView(btnTrustedDevices, btnParams())
        root.addView(btnNetworkSettings, btnParams())
        root.addView(btnSessionLog, btnParams())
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
        diagExecutor.shutdownNow()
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

    private fun isTvDevice(): Boolean {
        val uiMode = getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        return uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
    }

    private fun launchAccessibilitySettings() {
        try {
            startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
        } catch (_: Exception) {
            try {
                startActivity(Intent(Settings.ACTION_SETTINGS))
            } catch (_: Exception) {
            }
        }
    }

    private fun openAccessibilityWithGuidance() {
        if (!RemoteAssistService.isEnabled() &&
            (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU || isTvDevice())
        ) {
            AlertDialog.Builder(this)
                .setTitle(tr("androidBtnAccessibility"))
                .setMessage("${tr("androidAccessOff")}\n\n${tr("androidRestrictedHint")}")
                .setPositiveButton(tr("btnGrantAccess")) { _, _ -> launchAccessibilitySettings() }
                .setNegativeButton(tr("btnCancel"), null)
                .show()
        } else {
            launchAccessibilitySettings()
        }
    }

    private fun showNetworkSettingsDialog() {
        val scroll = ScrollView(this)
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(14), dp(20), dp(8))
        }
        scroll.addView(container)

        fun addLabel(textStr: String, topPad: Int = 8) {
            container.addView(
                TextView(this).apply {
                    text = textStr
                    textSize = 13f
                    setTextColor(Color.parseColor("#CBD5E1"))
                    setPadding(0, dp(topPad), 0, dp(4))
                },
            )
        }

        addLabel(tr("relaysHint"), 0)
        val relaysEdit = EditText(this).apply {
            setText(configStore.getRelays().joinToString("\n"))
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE
            minLines = 3
            maxLines = 6
            gravity = Gravity.TOP or Gravity.START
        }
        container.addView(relaysEdit)

        addLabel(tr("turnHint"), 12)
        val currentTurn = configStore.getTurnConfig()

        addLabel(tr("lblTurnServer"), 4)
        val turnUrlEdit = EditText(this).apply {
            hint = "turn:turn.example.com:3478"
            setText(currentTurn?.first ?: "")
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
        }
        container.addView(turnUrlEdit)

        addLabel(tr("lblTurnUser"), 4)
        val turnUserEdit = EditText(this).apply {
            setText(currentTurn?.second ?: "")
            inputType = InputType.TYPE_CLASS_TEXT
        }
        container.addView(turnUserEdit)

        addLabel(tr("lblTurnPass"), 4)
        val turnPassEdit = EditText(this).apply {
            setText(currentTurn?.third ?: "")
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        container.addView(turnPassEdit)

        addLabel(tr("updateManifestHint"), 12)
        val updateUrlEdit = EditText(this).apply {
            hint = "https://..."
            setText(configStore.updateUrl ?: "")
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
        }
        container.addView(updateUrlEdit)

        AlertDialog.Builder(this)
            .setTitle(tr("networkModalTitle"))
            .setView(scroll)
            .setPositiveButton(tr("btnSave")) { _, _ ->
                val relays = relaysEdit.text.toString()
                    .split("\n")
                    .map { it.trim() }
                    .filter { it.startsWith("wss://") }
                    .ifEmpty { ConfigStore.DEFAULT_RELAYS }
                configStore.saveNetworkConfig(
                    relays = relays,
                    turnUrl = turnUrlEdit.text.toString(),
                    turnUser = turnUserEdit.text.toString(),
                    turnPass = turnPassEdit.text.toString(),
                )
                configStore.updateUrl = updateUrlEdit.text.toString().trim().takeIf { it.isNotEmpty() }
                Toast.makeText(this, tr("toastNetworkUpdated"), Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton(tr("btnCancel"), null)
            .show()
    }

    private fun showTrustedDevicesDialog() {
        val scroll = ScrollView(this)
        val listContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(18), dp(12), dp(18), dp(8))
        }
        scroll.addView(listContainer)

        var dialog: AlertDialog? = null

        fun rebuildList() {
            listContainer.removeAllViews()
            val peers = configStore.getTrustedPeers()
            dialog?.setTitle(tr("trustedDevicesCount", "count" to peers.size.toString()))
            if (peers.isEmpty()) {
                listContainer.addView(
                    TextView(this).apply {
                        text = tr("recentEmpty")
                        textSize = 14f
                        setTextColor(Color.parseColor("#94A3B8"))
                        setPadding(0, dp(8), 0, dp(8))
                    },
                )
                return
            }
            for (peer in peers) {
                val row = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    setPadding(dp(12), dp(10), dp(12), dp(10))
                    background = GradientDrawable().apply {
                        setColor(Color.parseColor("#131B2E"))
                        cornerRadius = dp(10).toFloat()
                        setStroke(dp(1), Color.parseColor("#2A395C"))
                    }
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                    ).apply { bottomMargin = dp(8) }
                }
                val infoCol = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                        marginEnd = dp(8)
                    }
                }
                infoCol.addView(
                    TextView(this).apply {
                        text = peer.deviceName.ifBlank { E2eeCrypto.formatDeviceId(peer.deviceId) }
                        textSize = 15f
                        setTypeface(null, Typeface.BOLD)
                        setTextColor(Color.WHITE)
                        maxLines = 1
                        ellipsize = TextUtils.TruncateAt.END
                    },
                )
                infoCol.addView(
                    TextView(this).apply {
                        text = "${E2eeCrypto.formatDeviceId(peer.deviceId)} • ${tr("keyLabel", "fp" to peer.fingerprint)}"
                        textSize = 12f
                        setTextColor(Color.parseColor("#94A3B8"))
                        maxLines = 1
                        ellipsize = TextUtils.TruncateAt.END
                    },
                )
                val btnDel = Button(this).apply {
                    text = "✕ ${tr("btnDelete")}"
                    textSize = 12f
                    isAllCaps = false
                    setTextColor(Color.WHITE)
                    background = GradientDrawable().apply {
                        setColor(Color.parseColor("#B91C1C"))
                        cornerRadius = dp(8).toFloat()
                    }
                    setPadding(dp(10), dp(6), dp(10), dp(6))
                    minWidth = 0
                    minimumWidth = 0
                    minHeight = 0
                    minimumHeight = 0
                    setOnClickListener {
                        configStore.deleteTrustedKey(peer.pubKeySpkiB64)
                        refreshUi()
                        rebuildList()
                    }
                }
                row.addView(infoCol)
                row.addView(btnDel)
                listContainer.addView(row)
            }
        }

        rebuildList()
        val initialCount = configStore.getTrustedPeers().size
        dialog = AlertDialog.Builder(this)
            .setTitle(tr("trustedDevicesCount", "count" to initialCount.toString()))
            .setView(scroll)
            .setNegativeButton(tr("btnCancel"), null)
            .create()
        dialog.show()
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

    private fun showSessionLogDialog() {
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(10), dp(16), dp(12))
        }

        val logBg = StateListDrawable().apply {
            addState(
                intArrayOf(android.R.attr.state_focused),
                GradientDrawable().apply {
                    setColor(Color.parseColor("#0B101B"))
                    cornerRadius = dp(10).toFloat()
                    setStroke(dp(2), Color.parseColor("#93C5FD"))
                },
            )
            addState(
                intArrayOf(),
                GradientDrawable().apply {
                    setColor(Color.parseColor("#0B101B"))
                    cornerRadius = dp(10).toFloat()
                    setStroke(dp(1), Color.parseColor("#334155"))
                },
            )
        }

        val logTextView = TextView(this).apply {
            text = DiagLog.readAll(this@MainActivity).ifBlank { tr("diagEmpty") }
            typeface = Typeface.MONOSPACE
            textSize = 11.5f
            setTextColor(Color.parseColor("#E2E8F0"))
            setPadding(dp(10), dp(10), dp(10), dp(10))
            isFocusable = false
        }

        val logHeight = (resources.displayMetrics.heightPixels * 0.45f).toInt().coerceIn(dp(180), dp(340))
        val logScroll = ScrollView(this).apply {
            id = View.generateViewId()
            background = logBg
            isFocusable = true
            isFocusableInTouchMode = false
            descendantFocusability = ViewGroup.FOCUS_BLOCK_DESCENDANTS
            isVerticalScrollBarEnabled = true
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                logHeight,
            ).apply { bottomMargin = dp(12) }
            addView(logTextView)
        }

        fun makeDialogBtn(label: String, onClick: () -> Unit): Button {
            return Button(this).apply {
                id = View.generateViewId()
                text = label
                isAllCaps = false
                textSize = 13f
                setTextColor(Color.WHITE)
                gravity = Gravity.CENTER
                maxLines = 2
                ellipsize = TextUtils.TruncateAt.END
                setPadding(dp(10), dp(10), dp(10), dp(10))
                setBackgroundResource(R.drawable.focusable_btn_bg)
                isFocusable = true
                isFocusableInTouchMode = false
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
                setOnClickListener { onClick() }
            }
        }

        var dialog: AlertDialog? = null

        val btnCopy = makeDialogBtn(tr("btnCopyLog")) {
            val raw = DiagLog.readAll(this).ifBlank { "(empty)" }
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            cm.setPrimaryClip(ClipData.newPlainText("DirectDesk Session Log", raw))
            Toast.makeText(this, tr("toastLogCopied"), Toast.LENGTH_SHORT).show()
        }
        val btnExport = makeDialogBtn(tr("btnExportLog")) {
            diagExecutor.execute {
                try {
                    val saved = DiagLog.exportToDownloads(this@MainActivity)
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) {
                            Toast.makeText(
                                this@MainActivity,
                                tr("toastLogExported", "path" to "${saved.locationLabel}/${saved.displayName}"),
                                Toast.LENGTH_LONG,
                            ).show()
                        }
                    }
                } catch (e: Exception) {
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) {
                            Toast.makeText(
                                this@MainActivity,
                                e.message ?: "Export error",
                                Toast.LENGTH_LONG,
                            ).show()
                        }
                    }
                }
            }
        }
        val btnClear = makeDialogBtn(tr("btnClearLog")) {
            DiagLog.clear(this)
            logTextView.text = tr("diagEmpty")
            logScroll.post { logScroll.scrollTo(0, 0) }
        }
        val btnClose = makeDialogBtn(tr("btnCancel")) {
            dialog?.dismiss()
        }

        (btnCopy.layoutParams as LinearLayout.LayoutParams).marginEnd = dp(8)
        (btnClear.layoutParams as LinearLayout.LayoutParams).marginEnd = dp(8)

        logScroll.nextFocusRightId = btnCopy.id
        logScroll.nextFocusDownId = btnCopy.id

        val row1 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(8) }
            addView(btnCopy)
            addView(btnExport)
        }
        val row2 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
            addView(btnClear)
            addView(btnClose)
        }

        container.addView(logScroll)
        container.addView(row1)
        container.addView(row2)

        dialog = AlertDialog.Builder(this)
            .setTitle(tr("diagModalTitle"))
            .setView(container)
            .create()
        dialog.show()
        logScroll.post {
            logScroll.fullScroll(View.FOCUS_DOWN)
            btnCopy.requestFocus()
        }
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
