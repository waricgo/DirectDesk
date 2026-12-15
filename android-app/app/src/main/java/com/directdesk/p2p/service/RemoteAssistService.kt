package com.directdesk.p2p.service

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Context
import android.graphics.Path
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.DisplayMetrics
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import java.util.ArrayDeque

class RemoteAssistService : AccessibilityService() {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val gestureQueue = ArrayDeque<Pair<GestureDescription, Long>>()
    private var gestureInFlight = false
    private var watchdogRunnable: Runnable? = null

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // Not needed continuously; we inspect active window on demand
    }

    override fun onInterrupt() {
        // no-op
    }

    override fun onDestroy() {
        super.onDestroy()
        watchdogRunnable?.let { mainHandler.removeCallbacks(it) }
        watchdogRunnable = null
        gestureQueue.clear()
        gestureInFlight = false
        if (instance === this) instance = null
    }

    private fun getRealDisplaySize(): Pair<Int, Int> {
        try {
            val wm = getSystemService(Context.WINDOW_SERVICE) as? WindowManager
            if (wm != null) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    val bounds = wm.maximumWindowMetrics.bounds
                    return bounds.width().coerceAtLeast(1) to bounds.height().coerceAtLeast(1)
                } else {
                    val dm = DisplayMetrics()
                    @Suppress("DEPRECATION")
                    wm.defaultDisplay.getRealMetrics(dm)
                    return dm.widthPixels.coerceAtLeast(1) to dm.heightPixels.coerceAtLeast(1)
                }
            }
        } catch (_: Exception) {
        }
        val dm = resources.displayMetrics
        return dm.widthPixels.coerceAtLeast(1) to dm.heightPixels.coerceAtLeast(1)
    }

    private fun enqueueGesture(gesture: GestureDescription, durationMs: Long) {
        mainHandler.post {
            while (gestureQueue.size >= 8) {
                gestureQueue.removeFirst()
            }
            gestureQueue.addLast(gesture to durationMs)
            drainGestureQueue()
        }
    }

    private fun drainGestureQueue() {
        if (gestureInFlight) return
        val next = gestureQueue.pollFirst() ?: return
        val (gesture, durMs) = next
        gestureInFlight = true

        val watchdog = Runnable {
            watchdogRunnable = null
            gestureInFlight = false
            drainGestureQueue()
        }
        watchdogRunnable = watchdog
        mainHandler.postDelayed(watchdog, durMs + 450L)

        val accepted = dispatchGesture(
            gesture,
            object : GestureResultCallback() {
                override fun onCompleted(gestureDescription: GestureDescription?) {
                    finishGesture(watchdog)
                }

                override fun onCancelled(gestureDescription: GestureDescription?) {
                    finishGesture(watchdog)
                }
            },
            mainHandler,
        )
        if (!accepted) {
            finishGesture(watchdog)
        }
    }

    private fun finishGesture(watchdog: Runnable) {
        if (watchdogRunnable === watchdog) {
            mainHandler.removeCallbacks(watchdog)
            watchdogRunnable = null
        }
        gestureInFlight = false
        drainGestureQueue()
    }

    fun performTap(xNorm: Double, yNorm: Double, durationMs: Long = 85L) {
        if (!xNorm.isFinite() || !yNorm.isFinite()) return
        val (realW, realH) = getRealDisplaySize()
        val maxX = (realW - 1).coerceAtLeast(0).toFloat()
        val maxY = (realH - 1).coerceAtLeast(0).toFloat()
        val minX = if (maxX >= 2f) 1f else 0f
        val minY = if (maxY >= 2f) 1f else 0f
        val x = (xNorm.coerceIn(0.0, 1.0) * realW).toFloat().coerceIn(minX, maxX.coerceAtLeast(minX))
        val y = (yNorm.coerceIn(0.0, 1.0) * realH).toFloat().coerceIn(minY, maxY.coerceAtLeast(minY))
        val dur = durationMs.coerceIn(60L, 1200L)
        val path = Path().apply { moveTo(x, y) }
        val stroke = GestureDescription.StrokeDescription(path, 0L, dur)
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        enqueueGesture(gesture, dur)
    }

    fun performSwipe(
        x1Norm: Double,
        y1Norm: Double,
        x2Norm: Double,
        y2Norm: Double,
        durationMs: Long = 220L,
    ) {
        if (!x1Norm.isFinite() || !y1Norm.isFinite() || !x2Norm.isFinite() || !y2Norm.isFinite()) return
        val (realW, realH) = getRealDisplaySize()
        val maxX = (realW - 1).coerceAtLeast(0).toFloat()
        val maxY = (realH - 1).coerceAtLeast(0).toFloat()
        val minX = if (maxX >= 2f) 1f else 0f
        val minY = if (maxY >= 2f) 1f else 0f
        val x1 = (x1Norm.coerceIn(0.0, 1.0) * realW).toFloat().coerceIn(minX, maxX.coerceAtLeast(minX))
        val y1 = (y1Norm.coerceIn(0.0, 1.0) * realH).toFloat().coerceIn(minY, maxY.coerceAtLeast(minY))
        val x2 = (x2Norm.coerceIn(0.0, 1.0) * realW).toFloat().coerceIn(minX, maxX.coerceAtLeast(minX))
        val y2 = (y2Norm.coerceIn(0.0, 1.0) * realH).toFloat().coerceIn(minY, maxY.coerceAtLeast(minY))
        val dur = durationMs.coerceIn(80L, 1500L)
        val path = Path().apply {
            moveTo(x1, y1)
            lineTo(x2, y2)
        }
        val stroke = GestureDescription.StrokeDescription(path, 0L, dur)
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        enqueueGesture(gesture, dur)
    }

    fun performNavAction(action: String) {
        when (action) {
            "HOME" -> performGlobalAction(GLOBAL_ACTION_HOME)
            "BACK" -> performGlobalAction(GLOBAL_ACTION_BACK)
            "RECENTS" -> performGlobalAction(GLOBAL_ACTION_RECENTS)
            "NOTIFICATIONS" -> performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS)
            "DPAD_UP" -> moveFocusOrClick(View.FOCUS_UP)
            "DPAD_DOWN" -> moveFocusOrClick(View.FOCUS_DOWN)
            "DPAD_LEFT" -> moveFocusOrClick(View.FOCUS_LEFT)
            "DPAD_RIGHT" -> moveFocusOrClick(View.FOCUS_RIGHT)
            "DPAD_CENTER" -> clickFocusedNode()
        }
    }

    private fun moveFocusOrClick(direction: Int) {
        val root = rootInActiveWindow ?: return
        val focused = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            ?: root.findFocus(AccessibilityNodeInfo.FOCUS_ACCESSIBILITY)
        val next = focused?.focusSearch(direction)
        if (next != null) {
            next.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
            next.performAction(AccessibilityNodeInfo.ACTION_ACCESSIBILITY_FOCUS)
        } else {
            // Fallback directional swipe on Android TV launchers
            when (direction) {
                View.FOCUS_UP -> performSwipe(0.5, 0.65, 0.5, 0.35, 160)
                View.FOCUS_DOWN -> performSwipe(0.5, 0.35, 0.5, 0.65, 160)
                View.FOCUS_LEFT -> performSwipe(0.65, 0.5, 0.35, 0.5, 160)
                View.FOCUS_RIGHT -> performSwipe(0.35, 0.5, 0.65, 0.5, 160)
            }
        }
    }

    private fun clickFocusedNode() {
        val root = rootInActiveWindow ?: return
        val focused = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            ?: root.findFocus(AccessibilityNodeInfo.FOCUS_ACCESSIBILITY)
        if (focused != null) {
            focused.performAction(AccessibilityNodeInfo.ACTION_CLICK)
        } else {
            performTap(0.5, 0.5, 85L)
        }
    }

    fun insertText(text: String) {
        val root = rootInActiveWindow ?: return
        val target = findEditableNode(root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT))
            ?: findEditableNode(root)
            ?: return
        val current = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && target.isShowingHintText) {
            ""
        } else {
            target.text?.toString() ?: ""
        }
        val combined = if (text.length == 1) current + text else text
        val args = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, combined)
        }
        target.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
    }

    private fun findEditableNode(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
        if (node == null) return null
        if (node.isEditable) return node
        for (i in 0 until node.childCount) {
            val found = findEditableNode(node.getChild(i))
            if (found != null) return found
        }
        return null
    }

    companion object {
        @Volatile
        var instance: RemoteAssistService? = null

        fun isEnabled(): Boolean = instance != null
    }
}
