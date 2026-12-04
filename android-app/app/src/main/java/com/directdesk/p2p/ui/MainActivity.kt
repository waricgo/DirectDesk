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
import com.directdesk.p2p.R
import com.directdesk.p2p.crypto.ConfigStore
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.service.RemoteAssistService
import com.directdesk.p2p.service.ScreenHostService
import com.directdesk.p2p.webrtc.IncomingAuthPrompt

class MainActivity : AppCompatActivity() {

    private lateinit var configStore: ConfigStore
    private lateinit var codeText: TextView
    private lateinit var statusText: TextView
    private lateinit var accessText: TextView
    private lateinit var passwordText: TextView
    private lateinit var trustedText: TextView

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
                Toast.makeText(this, "Трансляция экрана не разрешена", Toast.LENGTH_SHORT).show()
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        configStore = ConfigStore(this)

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
            text = "DirectDesk P2P — Удалённая помощь"
            textSize = 24f
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.parseColor("#F1F5F9"))
        }
        val subtitle = TextView(this).apply {
            text = "Прямое подключение без серверов • Отпечаток ключа: $fingerprint"
            textSize = 14f
            setTextColor(Color.parseColor("#94A3B8"))
            setPadding(0, dp(4), 0, dp(18))
        }
        root.addView(title)
        root.addView(subtitle)

        // Card with 9-digit Code
        val codeCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundResource(R.drawable.focusable_card_bg)
            setPadding(dp(20), dp(18), dp(20), dp(18))
        }
        codeCard.addView(TextView(this).apply {
            text = "ВАШ 9-ЗНАЧНЫЙ КОД ДЛЯ ПОДКЛЮЧЕНИЯ"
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

        // Focusable Buttons (work with both Touchscreen and Android TV Remote D-Pad!)
        val btnStart = makeTvButton("▶ Включить приём подключений (экран + код)") {
            val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
            projectionLauncher.launch(mpm.createScreenCaptureIntent())
        }
        val btnStop = makeTvButton("■ Остановить приём / Завершить сеанс") {
            val stop = Intent(this, ScreenHostService::class.java).apply {
                action = ScreenHostService.ACTION_STOP
            }
            startService(stop)
            refreshUi()
        }
        val btnAccessibility = makeTvButton("1. Включить управление в «Спецвозможностях»") {
            startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
        }
        val btnPassword = makeTvButton("2. Задать постоянный пароль (для входа без пульта)") {
            showPasswordDialog()
        }
        val btnCopy = makeTvButton("Копировать 9-значный код") {
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            cm.setPrimaryClip(ClipData.newPlainText("DirectDesk ID", configStore.deviceId))
            Toast.makeText(this, "Код скопирован", Toast.LENGTH_SHORT).show()
        }
        val btnViewer = makeTvButton("🖥 Подключиться с этого устройства к ПК / ТВ") {
            startActivity(Intent(this, ViewerActivity::class.java))
        }

        root.addView(btnStart, btnParams())
        root.addView(btnStop, btnParams())
        root.addView(btnAccessibility, btnParams())
        root.addView(btnPassword, btnParams())
        root.addView(btnCopy, btnParams())
        root.addView(btnViewer, btnParams())

        setContentView(scroll)
        btnStart.requestFocus()

        ScreenHostService.statusCallback = { s ->
            statusText.text = "Статус: $s"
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
    }

    override fun onDestroy() {
        ScreenHostService.statusCallback = null
        ScreenHostService.promptCallback = null
        super.onDestroy()
    }

    private fun refreshUi() {
        statusText.text = if (ScreenHostService.isRunning) {
            "Статус: ${ScreenHostService.currentStatus}"
        } else {
            "Статус: Нажмите «Включить приём подключений»"
        }
        val accOn = RemoteAssistService.isEnabled()
        accessText.text = if (accOn) {
            "Управление (Спецвозможности): ВКЛЮЧЕНО"
        } else {
            "Управление (Спецвозможности): ВЫКЛЮЧЕНО — включите по кнопке ниже"
        }
        accessText.setTextColor(Color.parseColor(if (accOn) "#34D399" else "#FBBF24"))

        val hasPw = configStore.getPasswordRecord() != null
        passwordText.text = "Постоянный пароль: ${if (hasPw) "Установлен" else "Не задан"}"
        val trustedCount = configStore.getTrustedPeers().size
        trustedText.text = "Доверенных устройств: $trustedCount"
    }

    private fun showPasswordDialog() {
        val input = EditText(this).apply {
            hint = "Введите пароль (пусто — отключить)"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        AlertDialog.Builder(this)
            .setTitle("Постоянный пароль доступа")
            .setMessage("Хранится только в виде криптографического хеша PBKDF2 (600 000 итераций).")
            .setView(input)
            .setPositiveButton("Сохранить") { _, _ ->
                configStore.setPassword(input.text.toString())
                refreshUi()
                Toast.makeText(this, "Настройка пароля обновлена", Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton("Отмена", null)
            .show()
    }

    private fun showIncomingPromptDialog(prompt: IncomingAuthPrompt) {
        val dlg = AlertDialog.Builder(this)
            .setTitle("Запрос удалённой помощи")
            .setMessage(
                "Устройство: ${prompt.deviceName} (${E2eeCrypto.formatDeviceId(prompt.deviceId)})\n" +
                    "Код проверки: ${prompt.pairingCode}\n" +
                    "Ключ: ${prompt.fingerprint}",
            )
            .setCancelable(false)
            .setPositiveButton("Разрешить 1 раз") { _, _ -> prompt.onDecision("allow") }
            .setNeutralButton("Разрешить и запомнить") { _, _ ->
                prompt.onDecision("allow_trust")
                refreshUi()
            }
            .setNegativeButton("Отклонить") { _, _ -> prompt.onDecision("deny") }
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
